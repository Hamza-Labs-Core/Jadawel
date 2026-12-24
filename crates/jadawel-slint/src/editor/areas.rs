// SPDX-License-Identifier: MPL-2.0
//! Several areas that are selected together, and what is done with all of them.
use super::*;
use jadawel_core::model::MergedRange;
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

const ONE_AREA: &str = "This does not work with several selected areas. Select one area.";
const COPY_AREAS: (&str, &str) = (
    "These areas cannot be copied together. Select areas in the same rows or the same columns.",
    "لا يمكن نسخ هذه النطاقات معًا. حدد نطاقات في الصفوف نفسها أو في الأعمدة نفسها.",
);

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        ONE_AREA => "لا يعمل هذا مع عدة نطاقات محددة. حدد نطاقًا واحدًا.",
        _ => return None,
    })
}

/// How the user goes to other cells.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Go {
    /// With the keyboard.
    Move,
    /// With the mouse.
    Click,
    /// With Ctrl and the mouse: the cells that are selected stay so.
    Add,
}

/// The areas that are selected next to the one with the active cell.
#[derive(Default)]
pub(super) struct Areas {
    others: Vec<SelectionRange>,
    /// The sheet and the area that they belong to. When something else gets selected, they
    /// are not selected any more.
    of: Option<Owner>,
    /// Shift+F8: what is selected next is added.
    adding: bool,
    /// The active cell is only on its way to the cells that will be added.
    moving: bool,
}

/// A sheet, also by its name because another one can take its place, and the area there.
type Owner = (usize, String, SelectionRange);

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_add_areas(move |on| {
        if let Some(w) = weak.upgrade() {
            let mut e = model.borrow_mut();
            (e.areas.adding, e.areas.moving) = (on, false);
            e.sync_areas(&w);
        }
    });
}

/// The rows and columns that the areas share, if together they are one block of cells.
pub(super) type Block = (Vec<RangeInclusive<u32>>, Vec<RangeInclusive<u32>>);

fn block(areas: &[MergedRange]) -> Option<Block> {
    // One after the other, and none of them twice.
    let in_order = |mut lines: Vec<(u32, u32)>| {
        lines.sort_unstable();
        lines.dedup();
        let is_apart = lines.windows(2).all(|two| two[0].1 < two[1].0);
        let lines = lines.into_iter().map(|(from, to)| from..=to);
        is_apart.then(|| lines.collect::<Vec<_>>())
    };
    let rows = in_order(areas.iter().map(|a| (a.start_row, a.end_row)).collect())?;
    let cols = in_order(areas.iter().map(|a| (a.start_col, a.end_col)).collect())?;
    // Where they meet there is always an area.
    let places: BTreeSet<_> = areas.iter().map(|a| (a.start_row, a.start_col)).collect();
    (places.len() == areas.len() && areas.len() == rows.len() * cols.len()).then_some((rows, cols))
}

impl Editor {
    fn owner(&self) -> Option<Owner> {
        let area = self.viewport.selection?;
        Some((self.sheet, self.current().name.clone(), area))
    }

    /// The areas that are selected with the one of the active cell.
    pub(super) fn other_areas(&self) -> &[SelectionRange] {
        match !self.areas.others.is_empty() && self.areas.of == self.owner() {
            true => &self.areas.others,
            false => &[],
        }
    }

    /// Everything that is selected, first the area with the active cell.
    pub(super) fn selected_areas(&self) -> Vec<MergedRange> {
        let sheet = self.current();
        let others = self.other_areas().iter();
        std::iter::once(&self.selection())
            .chain(others)
            .map(|&area| self.viewport.cells_of(area, sheet))
            .collect()
    }

    /// The same without the rest of merged cells that are only partly selected.
    pub(super) fn picked_areas(&self) -> Vec<MergedRange> {
        std::iter::once(&self.selection())
            .chain(self.other_areas())
            .map(|area| {
                let (r1, c1, r2, c2) = area.normalized();
                MergedRange::clamped(r1, c1, r2, c2)
            })
            .collect()
    }

    /// The areas in the order in which they were selected, as they are printed.
    pub(super) fn printed_areas(&self) -> Vec<MergedRange> {
        let mut areas = self.picked_areas();
        areas.rotate_left(1);
        areas
    }

    /// For a command that can only work with one area.
    pub(super) fn one_area(&self) -> Result<()> {
        match self.other_areas() {
            [] => Ok(()),
            _ => Err(invalid(ONE_AREA)),
        }
    }

    /// The selected cells as one block to copy, or why they are none.
    pub(super) fn copied_block(&self, arabic: bool) -> std::result::Result<Block, String> {
        let (en, ar) = COPY_AREAS;
        block(&self.selected_areas()).ok_or_else(|| if arabic { ar } else { en }.into())
    }

    /// Select these as well. If nothing more is, merged cells are selected whole again.
    pub(super) fn select_others(&mut self, others: Vec<SelectionRange>) {
        self.areas.of = self.owner();
        if others.is_empty() {
            self.viewport.exact.clear();
        }
        self.areas.others = others;
    }

    /// Only these cells are selected, and not the hidden rest of merged cells.
    pub(super) fn keep_exact(&mut self) {
        let areas = self.viewport.selection.iter().chain(&self.areas.others);
        self.viewport.exact = areas.copied().collect();
    }

    /// Nothing more is added, and the next cells are selected alone.
    pub(super) fn stop_adding(&mut self) {
        (self.areas.adding, self.areas.moving) = (false, false);
    }

    /// Select other cells. `extend` makes the last area larger, and the others stay.
    pub(super) fn choose(&mut self, extend: bool, how: Go, go: impl FnOnce(&mut Self)) {
        let mut others = self.other_areas().to_vec();
        let adding = self.areas.adding;
        if !extend {
            if how == Go::Add || (adding && !self.areas.moving) {
                others.extend(self.viewport.selection);
            } else if !adding {
                others.clear();
            }
        }
        self.areas.moving = adding && !extend && how == Go::Move;
        go(self);
        if let Some(active) = self.viewport.selection.filter(|_| !extend) {
            others.retain(|area| area.normalized() != active.normalized());
        }
        self.select_others(others);
    }

    /// The marks in the grid and the note in the status bar.
    pub(super) fn sync_areas(&mut self, w: &Window) {
        self.viewport.more = self.other_areas().to_vec();
        if self.areas.of != self.owner() {
            // They do not come back when the same cells are selected again.
            self.areas.others.clear();
            self.viewport.exact.clear();
        }
        let count = match self.viewport.more.len() {
            0 => 0,
            others => others as i32 + 1,
        };
        w.set_area_count(count);
        w.set_adding_areas(self.areas.adding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_in_the_same_rows_or_columns_are_one_block() {
        let area = |r1, c1, r2, c2| MergedRange::clamped(r1, c1, r2, c2);
        let lines = |from, to| std::iter::once(from..=to).collect::<Vec<_>>();
        let one = area(1, 1, 3, 2);
        assert_eq!(block(&[one]), Some((lines(1, 3), lines(1, 2))));
        // In the order of the sheet, however they were selected.
        let across = [area(1, 5, 3, 5), one];
        assert_eq!(block(&across), Some((lines(1, 3), vec![1..=2, 5..=5])));
        let down = [area(7, 1, 7, 2), one];
        assert_eq!(block(&down), Some((vec![1..=3, 7..=7], lines(1, 2))));
        for other in [area(2, 5, 3, 5), area(1, 2, 3, 4), area(3, 1, 5, 2)] {
            assert_eq!(block(&[one, other]), None);
        }
        // What is left of a range with hidden rows and columns.
        let grid = [
            area(0, 0, 1, 0),
            area(0, 2, 1, 3),
            area(5, 0, 5, 0),
            area(5, 2, 5, 3),
        ];
        let both = (vec![0..=1, 5..=5], vec![0..=0, 2..=3]);
        assert_eq!(block(&grid), Some(both));
        assert_eq!(block(&grid[..3]), None);
        assert_eq!(block(&[one, one]), None);
    }
}
