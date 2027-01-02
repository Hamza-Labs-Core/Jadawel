// SPDX-License-Identifier: MPL-2.0
//! Which cells show a result that may be out of date: those that kept the one of the file
//! because it cannot be worked out here, although something that they read has changed, and
//! all that is worked out from them.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::inputs::{has_changed, Inputs};
use super::EvalCtx;
use crate::formula::ast::{CellCoord, DependencyGraph};
use crate::formula::cells::is_shared;
use crate::model::{CellError, CellValue, MergedRange, Workbook};

/// Why the result in a cell may be out of date.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OldResult {
    /// The formula needs a function that is not known here.
    Function(Arc<str>),
    /// It needs a name that is not known here.
    Name(Arc<str>),
    /// It reads another workbook.
    OtherFile,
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
            .get_or_insert_with(|| OldResult::Name(crate::formula::ast::without_mark(name).into()));
    }

    pub(super) fn lacks_file(&mut self) {
        self.unsupported = true;
        self.lacks.now.get_or_insert(OldResult::OtherFile);
    }

    /// Get ready for the next formula.
    pub(super) fn begin(&mut self) {
        self.draw = 0;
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

    /// What is out of date after a pass.
    pub(super) fn old_results(&mut self, wb: &Workbook, pass: &Pass<'_>) -> OldResults {
        let units: BTreeMap<CellCoord, MergedRange> = pass.areas.iter().copied().collect();
        let is_late = |ctx: &Self, at| pass.late.contains(at) || ctx.limit_coords.contains(at);
        // The cells of an older array formula are old together, each of them.
        let mut owners = HashMap::new();
        let mut kept = BTreeMap::new();
        for (&at, &area) in &units {
            if is_small(area) && pass.is_read(at) {
                owners.extend(cells_of(at.0, area).map(|cell| (cell, at)));
            } else if cells_of(at.0, area).any(|cell| cell != at && is_kept(wb, cell, true)) {
                // It was not worked out at all, except for its first cell.
                kept.insert(at, pass.is_read(at).then_some(OldResult::TooLarge));
            }
        }
        for at in pass.without.union(pass.late) {
            let is_late = is_late(self, at);
            if !is_kept(wb, *at, !is_late) {
                continue;
            }
            let why = self.lacks.by_cell.get(at).cloned();
            let why = why.or(is_late.then_some(OldResult::TooLarge));
            let owner = owners.get(at).unwrap_or(at);
            let known = kept.entry(*owner).or_insert(None);
            *known = known.take().or(why);
        }
        let mut inputs = Inputs::new(wb).without(pass.told);
        let worked_out = |at| value_of(wb, at).is_some_and(|(_, worked_out)| worked_out);
        let is_own = |at: &CellCoord| {
            // What was worked out before belongs to nobody knows which numbers.
            let is_unit = units.contains_key(at);
            !is_unit && worked_out(*at) || has_changed(&mut inputs, *at)
        };
        let own: Vec<CellCoord> = kept.keys().copied().filter(is_own).collect();
        if own.is_empty() {
            return Arc::default();
        }
        let mut marks = Marks {
            wb,
            pass,
            units: &units,
            kept: &kept,
            seen: HashSet::new(),
            old: BTreeMap::new(),
        };
        let (clear, others): (Vec<_>, Vec<_>) = own.into_iter().partition(|at| kept[at].is_some());
        marks.seen.extend(&clear);
        for &at in &clear {
            marks.mark(at, kept[&at].clone().unwrap_or(OldResult::Formula));
        }
        for at in clear {
            marks.spread(at);
        }
        // What is left has its own reason. Formulas that cannot be read are in no order.
        let mut left: BTreeSet<CellCoord> = others.into_iter().collect();
        let in_order: Vec<CellCoord> = (pass.order.iter().copied())
            .filter(|at| left.remove(at))
            .collect();
        for at in left.into_iter().chain(in_order) {
            if marks.seen.insert(at) {
                let unknown = pass.unknown_for(at).or_else(|| inputs.unresolved_for(at));
                marks.mark(at, unknown.map_or(OldResult::Formula, OldResult::Reads));
                marks.spread(at);
            }
        }
        Arc::new(marks.old)
    }
}

/// What a pass found out.
pub(super) struct Pass<'a> {
    pub(super) graph: &'a DependencyGraph,
    /// The formulas, each after those that it reads.
    pub(super) order: &'a [CellCoord],
    /// The cells that have no new result, or only one that says so.
    pub(super) without: &'a BTreeSet<CellCoord>,
    pub(super) late: &'a BTreeSet<CellCoord>,
    /// The cells of tables that had no result before the pass.
    pub(super) told: &'a BTreeSet<CellCoord>,
    /// The older array formulas, and what they fill.
    pub(super) areas: &'a [(CellCoord, MergedRange)],
}

impl Pass<'_> {
    fn is_read(&self, at: CellCoord) -> bool {
        self.graph.deps.contains_key(&at)
    }

    /// The first cell without a new result that a formula reads.
    fn unknown_for(&self, at: CellCoord) -> Option<CellCoord> {
        let reads = |at: &CellCoord| self.graph.deps.get(at).into_iter().flatten().copied();
        let all = reads(&at).flat_map(|read| {
            let inside = is_shared(read).then(|| reads(&read)).into_iter().flatten();
            std::iter::once(read).chain(inside)
        });
        all.into_iter()
            .find(|read| *read != at && self.without.contains(read))
    }
}

struct Marks<'a> {
    wb: &'a Workbook,
    pass: &'a Pass<'a>,
    units: &'a BTreeMap<CellCoord, MergedRange>,
    kept: &'a BTreeMap<CellCoord, Option<OldResult>>,
    seen: HashSet<CellCoord>,
    old: BTreeMap<CellCoord, OldResult>,
}

impl Marks<'_> {
    /// Mark a cell, or all that an older array formula fills.
    fn mark(&mut self, at: CellCoord, why: OldResult) {
        let one = MergedRange::clamped(at.1, at.2, at.1, at.2);
        let area = self.units.get(&at).copied().unwrap_or(one);
        for cell in cells_of(at.0, area) {
            if has_result(self.wb, cell) {
                self.old.entry(cell).or_insert_with(|| why.clone());
            }
        }
    }

    /// Mark all that is worked out from a cell, directly or not.
    fn spread(&mut self, from: CellCoord) {
        let graph = self.pass.graph;
        let mut next = vec![from];
        while let Some(at) = next.pop() {
            let readers = [graph.dependents.get(&at), graph.loose.get(&at)];
            for &reader in readers.into_iter().flatten().flatten() {
                if !self.seen.insert(reader) {
                    continue;
                }
                next.push(reader);
                if !is_shared(reader) {
                    let own = self.kept.get(&reader).cloned().flatten();
                    self.mark(reader, own.unwrap_or(OldResult::Reads(from)));
                }
            }
        }
    }
}

/// Whether an older array formula is not too large to be worked out.
pub(super) fn is_small(area: MergedRange) -> bool {
    let rows = u64::from(area.end_row.saturating_sub(area.start_row)) + 1;
    let cols = u64::from(area.end_col.saturating_sub(area.start_col)) + 1;
    rows * cols <= 4096
}

fn cells_of(sheet: usize, area: MergedRange) -> impl Iterator<Item = CellCoord> {
    let rows = area.start_row..=area.end_row;
    rows.flat_map(move |row| (area.start_col..=area.end_col).map(move |col| (sheet, row, col)))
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
pub(super) fn has_result(wb: &Workbook, at: CellCoord) -> bool {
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
