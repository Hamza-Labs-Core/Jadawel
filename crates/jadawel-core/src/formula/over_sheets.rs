// SPDX-License-Identifier: MPL-2.0
//! Formulas over several sheets, such as `SUM(Jan:Mar!B2)`. For what is worked out, each
//! sheet gives an argument of its own: `SUM(Jan!B2,Feb!B2,Mar!B2)`. So the formula depends on
//! these cells like any other one. Its text stays.
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use super::ast::Expr;
use super::cells::{RangeKey, SHARED_FROM};
use super::EvalLimits;
use crate::model::Workbook;

/// The functions that take such a reference, as Microsoft lists them in "Create a 3-D
/// reference to the same cell range on multiple worksheets". Others keep the result of the
/// file, and so do `HSTACK` and `VSTACK`, which are not worked out here at all.
const FUNCTIONS: &[&str] = &[
    "AVERAGE", "AVERAGEA", "COUNT", "COUNTA", "MAX", "MAXA", "MIN", "MINA", "PRODUCT", "STDEV",
    "STDEVA", "STDEVP", "STDEVPA", "SUM", "VAR", "VARA", "VARP", "VARPA",
];

/// Those that read a range once for all formulas.
const WITH_TOTALS: &[&str] = &["AVERAGE", "COUNT", "COUNTA", "MAX", "MIN", "SUM"];

/// The parser depth for a name that stands for such a reference, and how many names may
/// follow each other.
const NAME_DEPTH: usize = 64;
const MAX_NAMES: usize = 8;

/// How many arguments one formula may get.
const MOST_IN_FORMULA: usize = 4_096;

/// How many cells next to a range are passed in the time of one step.
const PASSED_IN_STEP: usize = 64;

pub(super) fn takes_sheets(function: &str) -> bool {
    FUNCTIONS.contains(&function)
}

/// Whether these are the same cells on several sheets.
pub(super) fn is_one_block(args: &[Expr]) -> bool {
    let cells = |arg: &Expr| match arg {
        Expr::RangeRef {
            sheet: Some(_),
            start_row,
            start_col,
            end_row,
            end_col,
        } => Some((*start_row, *start_col, *end_row, *end_col)),
        _ => None,
    };
    args.len() > 1
        && cells(&args[0]).is_some_and(|first| args.iter().all(|arg| cells(arg) == Some(first)))
}

/// What is known about a range that such a formula reads.
struct Known {
    /// The steps that it takes to read it.
    steps: usize,
    formulas: usize,
    is_followed: bool,
    has_totals: bool,
}

/// How much work formulas over several sheets may still take, all of them together. They
/// get it in the order of their cells. One that is not in it keeps its result, and what it
/// would take is not taken from the other formulas.
struct Work {
    most: usize,
    left: usize,
    /// How many cells may still be passed to find out what a range takes.
    looks: usize,
    most_cells: usize,
    /// The steps to ask for the formulas that fill a cell.
    spilled: usize,
    /// `None` is one that takes too much.
    ranges: HashMap<RangeKey, Option<Known>>,
    /// Whether the workbook has older array formulas. Their results can change what was
    /// read, so it is read again after them.
    has_arrays: Option<bool>,
    /// Whether a name could stand for several sheets, and those that do not.
    has_names: Option<bool>,
    plain: HashSet<(usize, String)>,
}

/// What a formula may do with references to several sheets.
pub(super) struct Allowance {
    /// How many more arguments it may get.
    places: usize,
    /// `None` for a part of a formula that was counted as a whole.
    work: Option<Work>,
    /// How many cells an older array formula has.
    cells: usize,
    was_refused: bool,
    names: usize,
}

impl Allowance {
    pub(super) fn for_part() -> Self {
        Self {
            places: MOST_IN_FORMULA,
            work: None,
            cells: 1,
            was_refused: false,
            names: 0,
        }
    }

    /// For all formulas of a workbook. `spilled` is what [`super::cells::FormulaCells`] says
    /// that it takes to ask for those that fill a cell.
    pub(super) fn for_workbook(limits: &EvalLimits, spilled: usize) -> Self {
        let most = limits.max_steps / 2;
        Self {
            work: Some(Work {
                most,
                left: most,
                looks: limits.max_steps.saturating_mul(8),
                most_cells: limits.max_range_elements,
                spilled,
                ranges: HashMap::new(),
                has_arrays: None,
                has_names: None,
                plain: HashSet::new(),
            }),
            ..Self::for_part()
        }
    }

    /// Start with the next formula. An older array formula has `cells` cells.
    pub(super) fn begin(&mut self, cells: usize) {
        self.places = MOST_IN_FORMULA;
        self.cells = cells.max(1);
        self.was_refused = false;
    }

    /// The steps that these formulas take.
    pub(super) fn spent(&self) -> usize {
        self.work.as_ref().map_or(0, |work| work.most - work.left)
    }

    /// Take what these cells on all of the sheets need, or say that it is too much.
    fn take(&mut self, wb: &Workbook, sheets: RangeInclusive<usize>, of: Cells) -> bool {
        let count = sheets.clone().count();
        let is_enough = count <= self.places
            && self
                .work
                .as_mut()
                .is_none_or(|work| work.take(wb, sheets, of, self.cells));
        if is_enough {
            self.places -= count;
        }
        self.was_refused |= !is_enough;
        is_enough
    }

    /// Whether the formulas in what a name stands for can be worked out. It is not put in
    /// the place of the name, but it is counted here.
    pub(super) fn has_room_for(
        &mut self,
        wb: &Workbook,
        scope: usize,
        name: &str,
        definition: &str,
    ) -> bool {
        let Some(work) = &mut self.work else {
            return true;
        };
        let has_names = *work.has_names.get_or_insert_with(|| {
            let own = wb
                .sheets
                .iter()
                .flat_map(|sheet| sheet.local_names.values());
            own.chain(wb.defined_names.values())
                .any(|def| may_span(def))
        });
        if !has_names || self.names >= MAX_NAMES {
            return true;
        }
        let key = (scope, name.to_owned());
        if work.plain.contains(&key) {
            return true;
        }
        let before = work.left;
        // So names that use each other come to an end.
        work.left = work.left.saturating_sub(1);
        if work.left == 0 {
            self.was_refused = true;
            return false;
        }
        let Ok(mut expr) = wb.parse_formula(definition, NAME_DEPTH) else {
            return true;
        };
        let was_refused = std::mem::take(&mut self.was_refused);
        self.names += 1;
        super::tables::resolve_part(wb, (scope, u32::MAX, u32::MAX), &mut expr, self);
        self.names -= 1;
        let has_room = !self.was_refused;
        self.was_refused |= was_refused;
        if let Some(work) = &mut self.work {
            if has_room && work.left + 1 == before {
                work.plain.insert(key);
            }
        }
        has_room
    }
}

/// The cells of a reference to several sheets.
#[derive(Clone, Copy)]
struct Cells {
    /// First row, first column, last row, last column.
    area: (u32, u32, u32, u32),
    is_range: bool,
    /// Whether the function reads each range once for all formulas.
    once: bool,
}

impl Work {
    fn take(
        &mut self,
        wb: &Workbook,
        sheets: RangeInclusive<usize>,
        of: Cells,
        cells: usize,
    ) -> bool {
        let has_arrays = *self.has_arrays.get_or_insert_with(|| has_arrays(wb));
        // Usually nothing changes any more the second time.
        let again = if has_arrays { 2 * cells } else { 0 };
        let mut total = 0usize;
        for sheet in sheets.clone() {
            let steps = if of.is_range {
                self.range(wb, sheet, of, again)
            } else {
                Some(2 + self.spilled + again)
            };
            total = match steps {
                Some(steps) => total.saturating_add(steps),
                None => return false,
            };
            if total > self.left {
                return false;
            }
        }
        self.left -= total;
        for sheet in sheets.filter(|_| of.is_range) {
            let known = self.ranges.get_mut(&key(sheet, of.area));
            if let Some(known) = known.and_then(Option::as_mut) {
                known.is_followed = true;
                known.has_totals |= of.once;
            }
        }
        true
    }

    /// The steps for one more formula that reads a range, those for its place in the order
    /// included.
    fn range(&mut self, wb: &Workbook, sheet: usize, of: Cells, again: usize) -> Option<usize> {
        let key = key(sheet, of.area);
        if !self.ranges.contains_key(&key) {
            let known = self.look(wb, key);
            self.ranges.insert(key, known);
        }
        let known = self.ranges.get(&key)?.as_ref()?;
        let follow = if known.is_followed && known.formulas >= SHARED_FROM {
            0
        } else {
            2 * known.formulas
        };
        let reads = again + usize::from(!(of.once && known.has_totals));
        let read = known.steps.saturating_mul(reads);
        Some(read.saturating_add(follow + 2 + self.spilled))
    }

    fn look(&mut self, wb: &Workbook, (sheet, r1, c1, r2, c2): RangeKey) -> Option<Known> {
        let (mut cells, mut passed, mut formulas) = (0usize, 0usize, 0usize);
        for (&(_, col), cell) in wb.sheets[sheet].cells.range((r1, 0)..=(r2, u32::MAX)) {
            self.looks = self.looks.checked_sub(1)?;
            if (c1..=c2).contains(&col) {
                cells += 1;
                formulas += usize::from(cell.formula.is_some());
            } else {
                passed += 1;
            }
            if cells > self.most_cells || cells + passed / PASSED_IN_STEP > self.left {
                return None;
            }
        }
        Some(Known {
            steps: cells + passed / PASSED_IN_STEP + 1,
            formulas,
            is_followed: false,
            has_totals: false,
        })
    }
}

fn key(sheet: usize, (r1, c1, r2, c2): (u32, u32, u32, u32)) -> RangeKey {
    (sheet, r1, c1, r2, c2)
}

fn has_arrays(wb: &Workbook) -> bool {
    let mut cells = wb.sheets.iter().flat_map(|sheet| sheet.cells.values());
    cells.any(|cell| {
        let area = cell.array_range.filter(|_| cell.formula.is_some());
        area.is_some_and(|a| (a.start_row, a.start_col) != (a.end_row, a.end_col))
    })
}

/// Whether there can be a reference to several sheets in the text of a name.
fn may_span(definition: &str) -> bool {
    definition
        .find(':')
        .is_some_and(|colon| definition[colon..].contains('!'))
}

/// Whether a name means other cells for each cell that uses it. A file has such cells as
/// they are seen from A1.
pub(super) fn is_relative(definition: &str) -> bool {
    !crate::edit::shift_formula_relative(definition, 1, 1).eq_ignore_ascii_case(definition)
}

/// Put a reference for each sheet in the place of those to several sheets. One with an end
/// that is not there stays, and so does one with a sheet whose cells could not be read, or
/// with more cells than there may be. The result is not known then. `sheet` is where the
/// names are looked up, and `is_own` tells those that the formula gives itself.
pub(super) fn spread(
    wb: &Workbook,
    sheet: usize,
    function: &str,
    args: &mut Vec<Expr>,
    is_own: impl Fn(&str) -> bool,
    allowance: &mut Allowance,
) {
    let several = |arg: &Expr| match arg {
        Expr::Name(name) if is_own(name) => None,
        Expr::Name(name) => {
            let (_, def) = wb.resolve_name(sheet, name)?;
            let def = may_span(def).then(|| wb.parse_formula(def, NAME_DEPTH).ok())??;
            Some((sheets_of(wb, &def)?, def))
        }
        arg => Some((sheets_of(wb, arg)?, arg.clone())),
    };
    let found: Vec<_> = args.iter().map(several).collect();
    if found.iter().all(Option::is_none) {
        return;
    }
    let cells_of = |found: &Option<(_, Expr)>| found.as_ref().and_then(|(_, cells)| area(cells));
    let once = WITH_TOTALS.contains(&function)
        && cells_of(&found[0]).is_some_and(|(_, is_range)| is_range)
        && found
            .iter()
            .all(|other| cells_of(other) == cells_of(&found[0]));
    let old = std::mem::take(args);
    for (arg, found) in old.into_iter().zip(found) {
        let cells = cells_of(&found).map(|(area, is_range)| Cells {
            area,
            is_range,
            once,
        });
        match found.zip(cells) {
            Some(((sheets, reference), cells)) if allowance.take(wb, sheets.clone(), cells) => {
                args.extend(sheets.map(|index| on_sheet(&reference, &wb.sheets[index].name)));
            }
            _ => args.push(arg),
        }
    }
}

/// The cells of a reference, and whether it is a range.
fn area(reference: &Expr) -> Option<((u32, u32, u32, u32), bool)> {
    match reference {
        Expr::CellRef { row, col, .. } => Some(((*row, *col, *row, *col), false)),
        Expr::RangeRef {
            start_row,
            start_col,
            end_row,
            end_col,
            ..
        } => Some(((*start_row, *start_col, *end_row, *end_col), true)),
        _ => None,
    }
}

/// The places of the sheets if this is a reference to several ones.
fn sheets_of(wb: &Workbook, reference: &Expr) -> Option<RangeInclusive<usize>> {
    let (Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. }) = reference else {
        return None;
    };
    let (first, last) = sheet.as_deref()?.split_once(':')?;
    let first = wb.sheet_index_by_name(first)?;
    let last = wb.sheet_index_by_name(last)?;
    let sheets = first.min(last)..=first.max(last);
    let is_whole = |index: usize| {
        let sheet = &wb.sheets[index];
        !sheet.truncated && !sheet.is_unread
    };
    sheets.clone().all(is_whole).then_some(sheets)
}

/// The same cells on this sheet.
fn on_sheet(reference: &Expr, name: &str) -> Expr {
    let mut reference = reference.clone();
    if let Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } = &mut reference {
        *sheet = Some(name.to_owned());
    }
    reference
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formula::tables;
    use crate::model::{Cell, CellValue, Sheet, SourceFormat};

    fn book() -> Workbook {
        let mut wb = Workbook::new("Book", SourceFormat::Xlsx);
        for name in ["Total", "Jan", "Feb", "Mar"] {
            wb.sheets.push(Sheet::new(name));
        }
        wb
    }

    /// The sheets of the arguments, in order.
    fn sheets(wb: &Workbook, formula: &str, allowance: &mut Allowance) -> Vec<String> {
        let mut expr = wb.parse_formula(formula, 64).unwrap();
        tables::resolve_one(wb, (0, 0, 0), &mut expr, 1, allowance);
        let Expr::Call { args, .. } = expr else {
            panic!("{formula}");
        };
        let sheet = |arg: Expr| match arg {
            Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => sheet.unwrap_or_default(),
            other => format!("{other:?}"),
        };
        args.into_iter().map(sheet).collect()
    }

    fn allowance(max_steps: usize) -> Allowance {
        let limits = EvalLimits {
            max_steps,
            ..Default::default()
        };
        Allowance::for_workbook(&limits, 0)
    }

    #[test]
    fn each_sheet_gives_an_argument() {
        let mut wb = book();
        let left = &mut allowance(1_000);
        let found = sheets(&wb, "SUM(A1,Jan:Mar!B2,Feb!C1)", left);
        assert_eq!(found, ["", "Jan", "Feb", "Mar", "Feb"]);
        assert!(left.spent() > 0);
        for formula in ["MEDIAN(Jan:Mar!B2)", "VSTACK(Jan:Mar!B2)"] {
            assert_eq!(sheets(&wb, formula, left), ["Jan:Mar"]);
        }
        assert_eq!(sheets(&wb, "SUM(Total:Jan!B2)", left), ["Total", "Jan"]);
        // The number of one that nobody could read is not known.
        wb.sheets[2].is_unread = true;
        assert_eq!(sheets(&wb, "SUM(Jan:Mar!B2)", left), ["Jan:Mar"]);
    }

    /// A range that was read for one sum is there for the next one.
    #[test]
    fn there_is_a_most_for_all_formulas_together() {
        let mut wb = book();
        for sheet in &mut wb.sheets {
            for row in 0..100 {
                for col in 0..2 {
                    let cell = Cell {
                        value: CellValue::Number(1.),
                        ..Default::default()
                    };
                    sheet.set_cell(row, col, cell);
                }
            }
        }
        // Half of it is for these: the columns of three sheets once, and no more.
        let left = &mut allowance(1_000);
        for function in ["SUM", "AVERAGE", "MAX"] {
            let formula = format!("{function}(Jan:Mar!A:A)");
            assert_eq!(sheets(&wb, &formula, left).len(), 3, "{formula}");
        }
        assert!((300..400).contains(&left.spent()), "{}", left.spent());
        assert_eq!(sheets(&wb, "SUM(Jan:Mar!B:B)", left), ["Jan:Mar"]);
        // This one reads them again.
        assert_eq!(sheets(&wb, "PRODUCT(Jan:Mar!A:A)", left), ["Jan:Mar"]);
        assert_eq!(sheets(&wb, "MIN(Jan:Mar!A:A)", left).len(), 3);
        assert_eq!(sheets(&wb, "SUM(Jan:Feb!B2)", left).len(), 2);
    }

    /// What a formula gives a name itself is not the name of the workbook.
    #[test]
    fn own_names_come_first() {
        let mut wb = book();
        let name = "Jan:Mar!$B$2".to_owned();
        wb.defined_names.insert("Quarter".into(), name);
        for (formula, is_own) in [
            ("LAMBDA(Quarter,SUM(Quarter))", true),
            ("LAMBDA(_xlop.Quarter,SUM(_xlpm.Quarter))", true),
            ("LET(Quarter,1,SUM(Quarter))", true),
            ("LAMBDA(x,SUM(Quarter))", false),
        ] {
            let mut expr = wb.parse_formula(formula, 64).unwrap();
            tables::resolve(&wb, (0, 0, 0), &mut expr);
            let has_sheets = format!("{expr:?}").contains("Feb");
            assert_eq!(!has_sheets, is_own, "{formula}");
        }
    }

    #[test]
    fn a_name_is_relative_if_one_part_of_it_is() {
        for name in [
            "Jan!$B$2",
            "Jan:Mar!$B$2",
            "'Q1 A1'!$B:$C",
            "SUM($1:$2)*LOG10(Rate)",
            "\"A1\"&15%",
        ] {
            assert!(!is_relative(name), "{name}");
        }
        for name in [
            "Jan!B2",
            "Jan:Mar!B2",
            "$B2",
            "'Q1'!B$2",
            "SUM($A$1:A1)",
            "B:B",
        ] {
            assert!(is_relative(name), "{name}");
        }
    }
}
