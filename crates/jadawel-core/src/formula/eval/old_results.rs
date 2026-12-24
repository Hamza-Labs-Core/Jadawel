// SPDX-License-Identifier: MPL-2.0
//! Which cells show a result that may be out of date: those that kept the one of the file
//! because it cannot be worked out here, and all that is worked out from them.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use super::EvalCtx;
use crate::formula::ast::{CellCoord, DependencyGraph};
use crate::formula::cells::is_shared;
use crate::model::{CellError, CellValue, Workbook};

/// Why the result in a cell may be out of date.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OldResult {
    /// The formula needs a function that is not known here.
    Function(Arc<str>),
    /// It needs a name that is not known here.
    Name(Arc<str>),
    /// Something else in it cannot be worked out here.
    Formula,
    /// It takes more work or time than there is.
    TooLarge,
    /// It reads this cell, which has no new result.
    Reads(CellCoord),
}

/// Such cells, with the reason for each.
pub type OldResults = Arc<BTreeMap<CellCoord, OldResult>>;

/// What the formulas of this pass need and do not find.
#[derive(Default)]
pub(super) struct Lacks {
    /// The first thing that the formula in work did not find.
    now: Option<OldResult>,
    by_cell: BTreeMap<CellCoord, OldResult>,
}

impl Lacks {
    pub(super) fn clone_now(&self) -> Option<OldResult> {
        self.now.clone()
    }

    /// What was not found for a part belongs to every cell that shows some of it.
    pub(super) fn also(&mut self, whole: &Option<OldResult>) {
        self.now = self.now.take().or_else(|| whole.clone());
    }
}

impl EvalCtx<'_, '_> {
    pub(super) fn lacks_function(&mut self, name: &str) {
        self.unsupported = true;
        self.lacks
            .now
            .get_or_insert_with(|| OldResult::Function(name.into()));
    }

    pub(super) fn lacks_name(&mut self, name: &str) {
        self.unsupported = true;
        self.lacks
            .now
            .get_or_insert_with(|| OldResult::Name(name.into()));
    }

    /// Get ready for the next formula.
    pub(super) fn begin(&mut self) {
        self.unsupported = false;
        self.limit_hit = false;
        self.lacks.now = None;
    }

    /// Take note of what the formula of a cell did not find.
    pub(super) fn note_lack(&mut self, at: CellCoord) {
        match self.lacks.now.clone().filter(|_| self.unsupported) {
            Some(lack) => self.lacks.by_cell.insert(at, lack),
            None => self.lacks.by_cell.remove(&at),
        };
    }

    /// What is out of date after a pass. `order` has the formulas, each after those it reads.
    pub(super) fn old_results(
        &mut self,
        wb: &Workbook,
        graph: &DependencyGraph,
        order: &[CellCoord],
        without: &BTreeSet<CellCoord>,
        late: &BTreeSet<CellCoord>,
    ) -> OldResults {
        let mut old = BTreeMap::new();
        let kept: BTreeSet<CellCoord> = (without.union(late).copied())
            .filter(|&at| {
                let has_time = !late.contains(&at) && !self.limit_coords.contains(&at);
                is_kept(wb, at, has_time)
            })
            .collect();
        if kept.is_empty() {
            return Arc::default();
        }
        for &at in &kept {
            let lack = self.lacks.by_cell.remove(&at);
            let is_late = late.contains(&at) || self.limit_coords.contains(&at);
            if let Some(why) = lack.or(is_late.then_some(OldResult::TooLarge)) {
                old.insert(at, why);
            }
        }
        let first: Vec<CellCoord> = old.keys().copied().collect();
        let mut seen: HashSet<CellCoord> = first.iter().copied().collect();
        let mut spread = |old: &mut BTreeMap<CellCoord, OldResult>, from: CellCoord| {
            let mut next = vec![from];
            while let Some(at) = next.pop() {
                for &reader in graph.dependents.get(&at).into_iter().flatten() {
                    if !seen.insert(reader) {
                        continue;
                    }
                    next.push(reader);
                    if !is_shared(reader) && has_result(wb, reader) {
                        old.entry(reader).or_insert(OldResult::Reads(from));
                    }
                }
            }
        };
        for at in first {
            spread(&mut old, at);
        }
        // What is left has its own reason. Formulas that cannot be read are in no order.
        let in_order: HashSet<CellCoord> = order.iter().copied().collect();
        let others = kept.iter().filter(|at| !in_order.contains(at));
        for &at in others.chain(order.iter().filter(|at| kept.contains(at))) {
            if old.contains_key(&at) {
                continue;
            }
            let reads = graph.deps.get(&at).into_iter().flatten();
            let unknown = reads.copied().find(|read| without.contains(read));
            old.insert(at, unknown.map_or(OldResult::Formula, OldResult::Reads));
            spread(&mut old, at);
        }
        Arc::new(old)
    }
}

/// A pass that had no time for any formula.
pub(super) fn all_late(wb: &Workbook, late: &BTreeSet<CellCoord>) -> OldResults {
    let kept = late.iter().filter(|&&at| is_kept(wb, at, false));
    Arc::new(kept.map(|&at| (at, OldResult::TooLarge)).collect())
}

fn value_of(wb: &Workbook, at: CellCoord) -> Option<(&CellValue, bool)> {
    let cell = wb.sheets.get(at.0)?.get_cell(at.1, at.2)?;
    Some((&cell.value, cell.worked_out.0))
}

/// Whether there is a result in the cell. One that says itself that there is none is not.
fn has_result(wb: &Workbook, at: CellCoord) -> bool {
    value_of(wb, at).is_some_and(|(value, _)| match value {
        CellValue::Empty => false,
        CellValue::Error(error) => !error.is_ours(),
        _ => true,
    })
}

/// Whether a cell without a new result has an older one. If there was time for it, only
/// that of the file stays.
fn is_kept(wb: &Workbook, at: CellCoord, has_time: bool) -> bool {
    has_result(wb, at)
        && value_of(wb, at).is_some_and(|(value, worked_out)| {
            let says_so = matches!(value, CellValue::Error(CellError::Name | CellError::Na));
            !worked_out || !has_time && !says_so
        })
}
