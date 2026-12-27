// SPDX-License-Identifier: MPL-2.0
//! One undo step of a workbook that is too large to be kept whole: only the cells that
//! changed, and everything that is not a cell.
use super::*;

type Changed = Vec<((u32, u32), Option<Cell>)>;

#[derive(Debug, Clone)]
pub(super) struct CellChange {
    /// The other state of the workbook, without its cells.
    pub(super) shell: Workbook,
    /// By sheet, the cells of the other state that are different.
    cells: Vec<Changed>,
}

/// The cells of `old` that `new` does not have like that, and `None` for the new ones.
fn changed(old: &Sheet, new: &Sheet) -> Changed {
    let gone = old
        .cells
        .iter()
        .filter(|(at, cell)| new.cells.get(*at) != Some(*cell));
    let mut out: Changed = gone.map(|(&at, cell)| (at, Some(cell.clone()))).collect();
    let added = new.cells.keys().filter(|at| !old.cells.contains_key(*at));
    out.extend(added.map(|&at| (at, None)));
    out
}

impl CellChange {
    /// Save only cells owned by a report. The caller has ruled out dependent formulas.
    pub(super) fn report(
        wb: &mut Workbook,
        index: usize,
        at: impl IntoIterator<Item = (u32, u32)>,
    ) -> Self {
        let mut cells = vec![Vec::new(); wb.sheets.len()];
        let sheet = &wb.sheets[index];
        cells[index] = at
            .into_iter()
            .map(|key| (key, sheet.cells.get(&key).cloned()))
            .collect();
        let maps: Vec<_> = wb
            .sheets
            .iter_mut()
            .map(|s| std::mem::take(&mut s.cells))
            .collect();
        let shell = wb.clone();
        for (s, map) in wb.sheets.iter_mut().zip(maps) {
            s.cells = map;
        }
        Self { shell, cells }
    }

    /// What leads from `new` back to `old`. Both have the same sheets.
    pub(super) fn between(mut old: Workbook, new: &Workbook) -> Self {
        let sheets = old.sheets.iter().zip(&new.sheets);
        let cells = sheets.map(|(old, new)| changed(old, new)).collect();
        for sheet in &mut old.sheets {
            sheet.cells.clear();
        }
        Self { shell: old, cells }
    }

    /// Put the other state in place, and keep this one.
    pub(super) fn swap(&mut self, wb: &mut Workbook) {
        for (i, changed) in self.cells.iter_mut().enumerate() {
            let mut cells = std::mem::take(&mut wb.sheets[i].cells);
            for (at, cell) in changed {
                let other = match cell.take() {
                    Some(cell) => cells.insert(*at, cell),
                    None => cells.remove(at),
                };
                *cell = other;
            }
            self.shell.sheets[i].cells = cells;
        }
        std::mem::swap(wb, &mut self.shell);
    }

    pub(super) fn size(&self) -> usize {
        let text = |cell: &Cell| {
            let value = match &cell.value {
                CellValue::Text(text) => text.len(),
                CellValue::RichText(runs) => runs.iter().map(|run| 64 + run.text.len()).sum(),
                _ => 0,
            };
            value + cell.formula.as_ref().map_or(0, |formula| formula.len())
        };
        let cells = self.cells.iter().flatten().map(|(_, cell)| {
            let own = std::mem::size_of::<((u32, u32), Option<Cell>)>();
            own + cell.as_ref().map_or(0, text)
        });
        approx_workbook_bytes(&self.shell).saturating_add(cells.sum())
    }
}
