// SPDX-License-Identifier: MPL-2.0
//! What a formula reads, as one number. A result that cannot be worked out here belongs to
//! the values that the formula read when the file was opened, and is out of date once these
//! are others.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::formula::ast::{asks_where, callback, callback_name, CellCoord, Expr};
use crate::formula::cells::RangeKey;
use crate::formula::excel_names::plain_function;
use crate::formula::tables;
use crate::model::{Cell, CellValue, MergedRange, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use crate::what_if::DataTable;

/// Nobody knows what the formula reads, so any edit can make its result old.
const ANY_EDIT: u64 = 1;
/// The result was out of date when the file was opened.
pub(crate) const WAS_OLD: u64 = 2;

/// How much work the numbers of all formulas may take.
const MAX_WORK: usize = 4_000_000;
const MAX_DEPTH: usize = 64;
const MAX_NAMES: usize = 8;

/// Functions with another result each time, or one that depends on more than cells.
const VOLATILE: &[&str] = &[
    "CELL",
    "INDIRECT",
    "INFO",
    "NOW",
    "OFFSET",
    "RAND",
    "RANDARRAY",
    "RANDBETWEEN",
    "TODAY",
];

/// The cells that a formula names.
#[derive(Debug, Default)]
pub(super) struct Reads {
    pub(super) ranges: Vec<RangeKey>,
    is_volatile: bool,
    /// The formula cannot be read, only the references in its text.
    is_unread: bool,
    /// It reads something else too, and nobody knows what.
    has_gap: bool,
    /// Whether a row is hidden matters to it.
    sees_hidden: bool,
    /// The names that `LET` and `LAMBDA` around this part give to their values.
    given: Vec<String>,
    // Follow references in each named function once, even for recursive calls.
    functions: std::collections::HashSet<(usize, String)>,
}

/// The name without what a file puts before one of `LET` or `LAMBDA`, and whether that was
/// there.
fn given_name(name: &str) -> (&str, bool) {
    let plain = name
        .strip_prefix("_xlpm.")
        .or_else(|| name.strip_prefix("_xlop."));
    (plain.unwrap_or(name), plain.is_some())
}

impl Reads {
    /// A table has the values and formulas above it and beside it. It puts others in the place of
    /// what is in its inputs, so that does not count.
    fn of_table(sheet: usize, DataTable { body, .. }: DataTable) -> Self {
        let (above, beside) = (body.start_row - 1, body.start_col - 1);
        Self {
            ranges: vec![
                (sheet, above, beside, above, body.end_col),
                (sheet, above, beside, body.end_row, beside),
            ],
            ..Self::default()
        }
    }

    pub(super) fn of(wb: &Workbook, at: CellCoord, formula: &str) -> Self {
        let mut reads = Self::default();
        reads.text(wb, at, formula, 0);
        reads
    }

    fn text(&mut self, wb: &Workbook, at: CellCoord, formula: &str, names: usize) {
        if let Ok(expr) = wb.parse_formula(formula, MAX_DEPTH) {
            self.parsed(wb, at, expr, names);
            return;
        }
        self.is_unread = true;
        let (pieces, functions) = pieces(formula);
        for function in functions {
            self.function(function);
        }
        for piece in pieces {
            let parts = match wb.parse_formula(piece, MAX_DEPTH) {
                Ok(expr) => {
                    self.parsed(wb, at, expr, names);
                    continue;
                }
                Err(_) => piece.split(':'),
            };
            // `A1:INDEX` is no range, but A1 is a cell.
            for part in parts {
                match wb.parse_formula(part, MAX_DEPTH) {
                    Ok(expr) => self.parsed(wb, at, expr, names),
                    Err(_) => self.has_gap = true,
                }
            }
        }
    }

    fn parsed(&mut self, wb: &Workbook, at: CellCoord, mut expr: Expr, names: usize) {
        tables::resolve(wb, at, &mut expr);
        self.walk(wb, at, &expr, names);
    }

    fn function(&mut self, name: &str) {
        let name = plain_function(name).to_ascii_uppercase();
        self.is_volatile |= VOLATILE.contains(&&*name);
        self.sees_hidden |= matches!(&*name, "SUBTOTAL" | "AGGREGATE");
    }

    fn is_given(&self, name: &str) -> bool {
        let (plain, is_marked) = given_name(name);
        is_marked || !self.given.is_empty() && self.given.contains(&plain.to_lowercase())
    }

    /// A function that is called, and what it reads if it is one of the workbook.
    fn called(&mut self, wb: &Workbook, at: CellCoord, name: &str, names: usize) {
        self.function(name);
        if names < MAX_NAMES
            && (!wb.defined_names.is_empty()
                || wb
                    .sheets
                    .get(at.0)
                    .is_some_and(|s| !s.local_names.is_empty()))
            && !self.functions.contains(&(at.0, name.to_owned()))
        {
            if let Some((_, def)) = super::arrays::named_lambda(wb, at, name) {
                self.functions.insert((at.0, name.to_owned()));
                let given = std::mem::take(&mut self.given);
                self.walk(wb, at, &def, names + 1);
                self.given = given;
            }
        }
    }

    fn walk(&mut self, wb: &Workbook, at: CellCoord, expr: &Expr, names: usize) {
        match expr {
            Expr::CellRef { sheet, row, col } => {
                self.add(wb, at.0, sheet.as_deref(), (*row, *col, *row, *col));
            }
            Expr::RangeRef {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => {
                let area = (*start_row, *start_col, *end_row, *end_col);
                self.add(wb, at.0, sheet.as_deref(), area);
            }
            Expr::Spilled(cell) => {
                self.walk(wb, at, cell, names);
                // The cells that the formula there fills now.
                let from = self.ranges.last().copied();
                let area = from.and_then(|(s, r, c, ..)| {
                    let area = wb.sheets.get(s)?.get_cell(r, c)?.array_range?;
                    Some((s, r, c, area.end_row, area.end_col))
                });
                self.ranges.extend(area);
            }
            // Its value is in the formula too.
            Expr::Name(name) if self.is_given(name) => {}
            Expr::Name(name) => match wb.resolve_name(at.0, name) {
                Some((scope, def)) if names < MAX_NAMES => {
                    let shifted = crate::edit::shift_defined_name(def, at.1.into(), at.2.into());
                    self.text(wb, (scope, at.1, at.2), &shifted, names + 1);
                }
                _ => self.has_gap = true,
            },
            Expr::StructuredRef(_) => self.has_gap = true,
            Expr::Unary { expr, .. } => self.walk(wb, at, expr, names),
            Expr::Binary { left, rest } => {
                self.walk(wb, at, left, names);
                for (_, right) in rest {
                    self.walk(wb, at, right, names);
                }
            }
            Expr::Call { name, args } => {
                self.called(wb, at, name, names);
                let outside = self.given.len();
                let last = args.len().saturating_sub(1);
                let step = match &**name {
                    "LET" => 2,
                    "LAMBDA" => 1,
                    _ => 0,
                };
                if step > 0 {
                    let names = args[..last].iter().step_by(step);
                    self.given.extend(names.filter_map(|arg| match arg {
                        Expr::Name(name) => Some(given_name(name).0.to_lowercase()),
                        _ => None,
                    }));
                }
                let callback = callback(name, args);
                for (index, arg) in args.iter().enumerate() {
                    // It is worked out for the sheet of the formula, like one that is called.
                    if let (Expr::Name(function), true) = (arg, callback == Some(index)) {
                        if !self.is_given(function) {
                            self.called(wb, at, callback_name(function), names);
                        }
                        continue;
                    }
                    let is_place = matches!(arg, Expr::CellRef { .. } | Expr::RangeRef { .. })
                        && asks_where(name, args, index);
                    if !is_place {
                        self.walk(wb, at, arg, names);
                    }
                }
                self.given.truncate(outside);
            }
            // No edit here changes another workbook.
            Expr::ExternalInert(_)
            | Expr::Number(_)
            | Expr::Text(_)
            | Expr::Bool(_)
            | Expr::Error(_)
            | Expr::Array(_)
            | Expr::Missing => {}
        }
    }

    fn add(
        &mut self,
        wb: &Workbook,
        home: usize,
        sheet: Option<&str>,
        (r1, c1, r2, c2): (u32, u32, u32, u32),
    ) {
        let sheets = match sheet {
            None => home..=home,
            Some(name) => match wb.sheet_index_by_name(name) {
                Some(index) => index..=index,
                // `'Jan 1:Mar 3'!B2` is a cell of each sheet from one to the other.
                None => {
                    let ends = name.split_once(':').and_then(|(first, last)| {
                        let first = wb.sheet_index_by_name(first)?;
                        Some((first, wb.sheet_index_by_name(last)?))
                    });
                    let Some((first, last)) = ends else {
                        self.has_gap = true;
                        return;
                    };
                    first.min(last)..=first.max(last)
                }
            },
        };
        let (rows, cols) = ((r1.min(r2), r1.max(r2)), (c1.min(c2), c1.max(c2)));
        self.ranges
            .extend(sheets.map(|sheet| (sheet, rows.0, cols.0, rows.1, cols.1)));
    }
}

/// What looks like a reference or a name in a formula that cannot be read, and the
/// functions in it.
fn pieces(formula: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut found, mut functions) = (Vec::new(), Vec::new());
    let mut at = 0;
    while let Some(c) = formula[at..].chars().next() {
        if c == '"' {
            at = closed(formula, at, '"');
            continue;
        }
        if !starts(c) {
            at += c.len_utf8();
            continue;
        }
        let mut end = part(formula, at);
        let is_call = |end: usize| formula[end..].starts_with('(');
        if is_call(end) {
            functions.push(&formula[at..end]);
            at = end;
            continue;
        }
        let second = formula[end..].strip_prefix(':');
        if second.is_some_and(|rest| rest.starts_with(starts)) {
            let last = part(formula, end + 1);
            // Of `A1:INDEX(` the function comes next.
            if !is_call(last) {
                end = last;
            }
        }
        found.push(&formula[at..end]);
        at = end;
    }
    (found, functions)
}

fn starts(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '\'' | '[' | '\\')
}

/// Where the text in quotes that starts at `at` ends.
fn closed(formula: &str, at: usize, quote: char) -> usize {
    let inside = at + quote.len_utf8();
    let end = formula[inside..].find(quote);
    end.map_or(formula.len(), |end| inside + end + quote.len_utf8())
}

/// Where a name or a reference that starts at `at` ends, with its sheet.
fn part(formula: &str, mut at: usize) -> usize {
    while let Some(c) = formula[at..].chars().next() {
        at = match c {
            '\'' => closed(formula, at, '\''),
            '[' => {
                let mut depth = 0usize;
                let end = formula[at..].char_indices().find(|&(_, c)| {
                    match c {
                        '[' => depth += 1,
                        ']' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                end.map_or(formula.len(), |(end, _)| at + end + 1)
            }
            _ if starts(c) || matches!(c, '.' | '!' | '?' | '#') => at + c.len_utf8(),
            _ => return at,
        };
    }
    at
}

/// The rows of a column that have a value, each with the sum of the numbers up to there.
type Column = Vec<(u32, u64)>;

/// The numbers for what formulas read. The one of a range comes from sums over its
/// columns, so ten thousand ranges that grow by a row each are read once.
pub(super) struct Inputs<'a> {
    wb: &'a Workbook,
    sheets: HashMap<(usize, bool), BTreeMap<u32, Column>>,
    /// The rows of each column with a cell that has no result, whatever it shows.
    unresolved: BTreeMap<(usize, u32), Vec<u32>>,
    left: usize,
}

/// Odd, so that no two rows give the same factor and each factor has an inverse.
const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;
const INVERSE: u64 = {
    let mut inverse = FACTOR;
    let mut round = 0;
    while round < 6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(FACTOR.wrapping_mul(inverse)));
        round += 1;
    }
    inverse
};

fn mixed(n: u64) -> u64 {
    let n = (n ^ (n >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let n = (n ^ (n >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    n ^ (n >> 31)
}

/// The same number each time and on each computer, since a file has some of them.
pub(crate) fn text_number(text: &str) -> u64 {
    let bytes = text.bytes();
    mixed(bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    }))
}

fn value_number(value: &CellValue) -> u64 {
    match value {
        CellValue::Empty => 0,
        // Excel and Jadawel may differ in the last digits of a number that they work out.
        CellValue::Number(n) if *n == 0. => mixed(1),
        CellValue::Number(n) => mixed((n.to_bits().wrapping_add(1 << 11) >> 12) ^ (1 << 60)),
        CellValue::Bool(b) => mixed(2 + u64::from(*b)),
        CellValue::Error(error) => mixed(text_number(error.as_str()) ^ 4),
        CellValue::Text(_) | CellValue::RichText(_) => text_number(&value.to_plain_string()),
    }
}

impl<'a> Inputs<'a> {
    pub(super) fn new(wb: &'a Workbook) -> Self {
        Self {
            wb,
            sheets: HashMap::new(),
            unresolved: BTreeMap::new(),
            left: MAX_WORK,
        }
    }

    /// These cells have no result. They can show the value that they had in the file, and still
    /// nothing that reads them has the inputs of then.
    pub(super) fn without(mut self, cells: &BTreeSet<CellCoord>) -> Self {
        for &(sheet, row, col) in cells {
            // They come in the order of their rows.
            self.unresolved.entry((sheet, col)).or_default().push(row);
        }
        self
    }

    fn unresolved_in(&self, (sheet, r1, c1, r2, c2): RangeKey) -> Option<CellCoord> {
        let mut columns = self.unresolved.range((sheet, c1)..=(sheet, c2));
        columns.find_map(|(&(_, col), rows)| {
            let next = rows.partition_point(|&row| row < r1);
            let row = rows.get(next).filter(|&&row| row <= r2);
            row.map(|&row| (sheet, row, col))
        })
    }

    /// The first of the cells without a result that the formula in a cell reads.
    pub(super) fn unresolved_for(&self, at: CellCoord) -> Option<CellCoord> {
        if self.unresolved.is_empty() {
            return None;
        }
        let cell = self.wb.sheets.get(at.0)?.get_cell(at.1, at.2)?;
        let reads = Reads::of(self.wb, at, cell.formula.as_deref()?);
        let mut ranges = reads.ranges.into_iter();
        ranges.find_map(|range| self.unresolved_in(range))
    }

    fn spend(&mut self, work: usize) -> bool {
        self.left = self.left.saturating_sub(work);
        self.left > 0
    }

    fn table(&self, (sheet, row, col): CellCoord) -> Option<DataTable> {
        DataTable::of(self.wb.sheets.get(sheet)?.get_cell(row, col)?)
    }

    /// The number for the formula in a cell.
    pub(super) fn number(&mut self, at: CellCoord, formula: &str) -> u64 {
        if !self.spend(4 + formula.len() / 4) {
            return ANY_EDIT;
        }
        let reads = match self.table(at) {
            Some(table) => Reads::of_table(at.0, table),
            None => Reads::of(self.wb, at, formula),
        };
        // A mark too many is better than an old number without one.
        if reads.is_volatile || reads.has_gap || reads.is_unread && reads.ranges.is_empty() {
            return ANY_EDIT;
        }
        let mut ranges = reads.ranges.iter();
        if ranges.any(|&range| self.unresolved_in(range).is_some()) {
            return ANY_EDIT;
        }
        let mut hash = 0;
        for &range in &reads.ranges {
            let Some(number) = self.range(range, reads.sees_hidden) else {
                return ANY_EDIT;
            };
            hash = mixed(hash ^ number);
        }
        // Three numbers have a meaning of their own.
        hash.max(WAS_OLD + 1)
    }

    fn range(&mut self, (sheet, r1, c1, r2, c2): RangeKey, sees_hidden: bool) -> Option<u64> {
        let key = (sheet, sees_hidden);
        if !self.sheets.contains_key(&key) {
            let cells = self
                .wb
                .sheets
                .get(sheet)
                .map_or(0, |sheet| sheet.cells.len());
            if !self.spend(cells / 4) {
                return None;
            }
            self.sheets
                .insert(key, columns(self.wb, sheet, sees_hidden));
        }
        let columns = self.sheets.get(&key)?.range(c1..=c2);
        let mut hash = mixed(u64::from(r2 - r1) << 32 | u64::from(c2 - c1));
        let back = INVERSE.wrapping_pow(r1);
        let mut work = 1;
        for (&col, rows) in columns {
            work += 1;
            let from = rows.partition_point(|&(row, _)| row < r1);
            let to = rows.partition_point(|&(row, _)| row <= r2);
            if from == to {
                continue;
            }
            let before = from.checked_sub(1).map_or(0, |last| rows[last].1);
            let sum = rows[to - 1].1.wrapping_sub(before).wrapping_mul(back);
            hash = mixed(hash ^ mixed(sum).wrapping_add(u64::from(col - c1)));
        }
        self.spend(work).then_some(hash)
    }
}

fn columns(wb: &Workbook, sheet: usize, sees_hidden: bool) -> BTreeMap<u32, Column> {
    let mut out = BTreeMap::<u32, Column>::new();
    let Some(sheet) = wb.sheets.get(sheet) else {
        return out;
    };
    let mut now = (0, 1u64, false);
    for (&(row, col), cell) in sheet.cells.scan() {
        if row != now.0 {
            let factor = now.1.wrapping_mul(FACTOR.wrapping_pow(row - now.0));
            now = (row, factor, false);
            now.2 = sees_hidden && sheet.skip_row(row, true);
        } else if row == 0 && sees_hidden {
            now.2 = sheet.skip_row(0, true);
        }
        let mut number = value_number(&cell.value);
        if number == 0 {
            continue;
        }
        if now.2 {
            number = mixed(number);
        }
        let rows = out.entry(col).or_default();
        let sum = rows.last().map_or(0, |&(_, sum)| sum);
        rows.push((row, sum.wrapping_add(number.wrapping_mul(now.1))));
    }
    out
}

/// Whether this formula fills several cells that somebody chose.
fn is_array(cell: &Cell) -> bool {
    let area = cell.fixed_array();
    area.is_some_and(|a| (a.start_row, a.start_col) != (a.end_row, a.end_col))
}

/// Take down what the formulas of a file read, before an edit changes it. This happens once
/// for each formula. `old` says whether the result of a cell is out of date now.
pub(crate) fn note(wb: &mut Workbook, old: impl Fn(CellCoord) -> bool) {
    let mut inputs = Inputs::new(wb);
    let mut found = Vec::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        for (&(row, col), cell) in sheet.cells.busy() {
            let Some(formula) = &cell.formula else {
                continue;
            };
            let at = (index, row, col);
            let is_new = match cell.inputs.0 {
                0 => is_array(cell) || !cell.worked_out.0 && !cell.value.is_empty(),
                // It had a new result since.
                WAS_OLD => {
                    // Only the first cell of a table has a formula, for all of them.
                    let mut cells = DataTable::of(cell).into_iter().flat_map(|t| t.positions());
                    let keeps = |at| sheet.cells.get(&at).is_some_and(super::shows_unresolved);
                    !old(at) && !cells.any(|at| old((index, at.0, at.1)) || keeps(at))
                }
                _ => false,
            };
            if is_new {
                found.push((at, inputs.number(at, formula)));
            }
        }
    }
    let fresh: BTreeSet<CellCoord> = found.iter().map(|&(at, _)| at).collect();
    for ((sheet, row, col), number) in found {
        if let Some(cell) = wb.sheets[sheet].cells.get_mut(&(row, col)) {
            cell.inputs.0 = number;
        }
    }
    let tables = if fresh.is_empty() {
        Vec::new()
    } else {
        super::what_if::tables(wb)
    };
    if tables.is_empty() {
        return;
    }
    let past = Past::new(wb, BTreeSet::new(), Vec::new());
    for (at, number) in past.sources_read(&tables) {
        let cell = wb.sheets[at.0].cells.get_mut(&(at.1, at.2));
        if let Some(cell) = cell.filter(|_| fresh.contains(&at)) {
            cell.inputs.1 = number;
        }
    }
}

/// The cells that have their values from formulas. Each column has the first rows of what these
/// fill there, and the last rows, both in order.
#[derive(Default)]
struct Sources {
    columns: BTreeMap<(usize, u32), (Vec<u32>, Vec<u32>)>,
    left: usize,
}

impl Sources {
    fn new(wb: &Workbook) -> Self {
        let mut found = Self {
            columns: BTreeMap::new(),
            left: MAX_WORK,
        };
        for (index, sheet) in wb.sheets.iter().enumerate() {
            for (&(row, col), cell) in sheet.cells.busy() {
                // What a table shows is a value for the others.
                if cell.formula.is_none() || DataTable::of(cell).is_some() {
                    continue;
                }
                let one = MergedRange::clamped(row, col, row, col);
                let area = cell.array_range.unwrap_or(one);
                if !found.spend(area.end_col.saturating_sub(area.start_col) as usize + 1) {
                    return found;
                }
                for col in area.start_col..=area.end_col {
                    let (starts, ends) = found.columns.entry((index, col)).or_default();
                    starts.push(area.start_row);
                    ends.push(area.end_row);
                }
            }
        }
        for (starts, ends) in found.columns.values_mut() {
            starts.sort_unstable();
            ends.sort_unstable();
        }
        found
    }

    fn spend(&mut self, work: usize) -> bool {
        self.left = self.left.saturating_sub(work);
        self.left > 0
    }

    /// How many of them there are in these ranges, and one more, or 0 if that takes too much work.
    fn number(&mut self, ranges: &[RangeKey]) -> u32 {
        let mut number = 1;
        for &(sheet, r1, c1, r2, c2) in ranges {
            let mut work = 1;
            for (starts, ends) in self.columns.range((sheet, c1)..=(sheet, c2)).map(|c| c.1) {
                work += 1;
                let above = ends.partition_point(|&row| row < r1);
                let begun = starts.partition_point(|&row| row <= r2);
                number += begun.saturating_sub(above);
            }
            if !self.spend(work) {
                return 0;
            }
        }
        u32::try_from(number).unwrap_or(0)
    }
}

/// Whether a formula reads something else than it did when the file was opened.
pub(super) fn has_changed(inputs: &mut Inputs<'_>, at: CellCoord) -> bool {
    let cell = inputs.wb.sheets.get(at.0);
    let Some(cell) = cell.and_then(|sheet| sheet.get_cell(at.1, at.2)) else {
        return true;
    };
    match (&cell.formula, cell.inputs.0) {
        (Some(formula), before) if before > WAS_OLD => inputs.number(at, formula) != before,
        _ => true,
    }
}

/// Whether the results that a file has for a data table still belong to what there is now. While
/// the table tries a value, a formula can read cells that it does not read otherwise. So all that
/// it could read counts, through other formulas as well.
pub(super) struct Past<'a> {
    inputs: Inputs<'a>,
    /// The cells that the table gives other values.
    replaced: Vec<CellCoord>,
    /// The rows of each column with a formula that is still to be looked at.
    formulas: Option<BTreeMap<(usize, u32), BTreeSet<u32>>>,
    /// The formulas that fill several cells.
    areas: Vec<(CellCoord, MergedRange)>,
    /// A value in the place of a formula stays as it is while the table tries others.
    sources: Sources,
}

impl<'a> Past<'a> {
    /// `without` has all cells that have no result.
    pub(super) fn new(
        wb: &'a Workbook,
        mut without: BTreeSet<CellCoord>,
        replaced: Vec<CellCoord>,
    ) -> Self {
        for at in &replaced {
            without.remove(at);
        }
        Self {
            inputs: Inputs::new(wb).without(&without),
            replaced,
            formulas: None,
            areas: Vec::new(),
            sources: Sources::default(),
        }
    }

    /// For each formula that one of the tables can read, also through others, how many of the cells
    /// that it reads have their value from a formula. See [`Sources::number`].
    fn sources_read(mut self, tables: &[(usize, DataTable)]) -> Vec<(CellCoord, u32)> {
        let mut found = Vec::new();
        let mut reached = Vec::new();
        if !self.find_formulas() {
            return found;
        }
        // Without any number all of them count as changed.
        if !self.find_read(tables, &mut reached) {
            return found;
        }
        let wb = self.inputs.wb;
        let mut next = 0;
        while let Some(&at) = reached.get(next) {
            next += 1;
            let cell = wb.sheets.get(at.0).and_then(|s| s.get_cell(at.1, at.2));
            let Some(formula) = cell.and_then(|cell| cell.formula.as_deref()) else {
                continue;
            };
            let ranges = Reads::of(wb, at, formula).ranges;
            found.push((at, self.sources.number(&ranges)));
            let is_done = self.inputs.spend(4 + formula.len() / 4)
                && ranges
                    .into_iter()
                    .all(|range| self.take_counted(range, &mut reached));
            // Those that are left have no number, so they count as changed.
            if !is_done {
                break;
            }
        }
        found
    }

    /// Take the formulas of these tables. Returns whether that was not too much work.
    fn find_read(&mut self, tables: &[(usize, DataTable)], reached: &mut Vec<CellCoord>) -> bool {
        tables.iter().all(|&(sheet, table)| {
            let body = table.body;
            let first = table.source((body.start_row, body.start_col));
            let last = table.source((body.end_row, body.end_col));
            self.take_counted((sheet, first.0, first.1, last.0, last.1), reached)
        })
    }

    /// Whether the numbers and formulas around a table are those of the file. Whether one of them
    /// has no result only matters to the cells that use it.
    pub(super) fn has_same_headers(&mut self, table: CellCoord) -> bool {
        let unresolved = std::mem::take(&mut self.inputs.unresolved);
        let is_same = !has_changed(&mut self.inputs, table);
        self.inputs.unresolved = unresolved;
        is_same
    }

    /// Whether nothing changed for a formula, nor for any formula that it could read. Each of
    /// those is looked at once, unless something is found.
    pub(super) fn is_same(&mut self, at: CellCoord) -> bool {
        if has_changed(&mut self.inputs, at) || !self.find_formulas() {
            return false;
        }
        // It is not there any more if another formula read it, and nothing was found.
        let mut seen = Vec::new();
        let mut is_same = self.take_counted((at.0, at.1, at.2, at.1, at.2), &mut seen);
        let mut next = 0;
        while is_same {
            let Some(&at) = seen.get(next) else {
                return true;
            };
            next += 1;
            is_same = self.follow(at, &mut seen);
        }
        // Another formula can read some of them and not what was found.
        for (sheet, row, col) in seen {
            let formulas = self.formulas.get_or_insert_default();
            formulas.entry((sheet, col)).or_default().insert(row);
        }
        false
    }

    /// Take the formulas that this one reads. Returns whether it is as it was.
    fn follow(&mut self, at: CellCoord, found: &mut Vec<CellCoord>) -> bool {
        if has_changed(&mut self.inputs, at) {
            return false;
        }
        let wb = self.inputs.wb;
        let cell = wb.sheets.get(at.0).and_then(|s| s.get_cell(at.1, at.2));
        let Some((cell, formula)) = cell.and_then(|cell| Some((cell, cell.formula.as_deref()?)))
        else {
            return false;
        };
        if !self.inputs.spend(4 + formula.len() / 4) {
            return false;
        }
        let ranges = Reads::of(wb, at, formula).ranges;
        let sources = self.sources.number(&ranges);
        if sources == 0 || sources != cell.inputs.1 {
            return false;
        }
        ranges
            .into_iter()
            .all(|range| self.take_counted(range, found))
    }

    /// [`Self::take`], and count what was looked at. Returns whether there is still room for more.
    fn take_counted(&mut self, range: RangeKey, found: &mut Vec<CellCoord>) -> bool {
        let before = found.len();
        let columns = self.take(range, found);
        let work = columns + self.areas.len() + found.len() - before;
        self.inputs.spend(1 + work)
    }

    /// Returns how many columns with formulas there were.
    fn take(&mut self, range: RangeKey, found: &mut Vec<CellCoord>) -> usize {
        let Some(formulas) = &mut self.formulas else {
            return 0;
        };
        let (sheet, r1, c1, r2, c2) = range;
        let mut columns = 0;
        for (&(_, col), rows) in formulas.range_mut((sheet, c1)..=(sheet, c2)) {
            columns += 1;
            let taken: Vec<u32> = rows.range(r1..=r2).copied().collect();
            for row in taken {
                rows.remove(&row);
                found.push((sheet, row, col));
            }
        }
        // A cell in such an area has its value from the formula in the first one.
        for &(at, area) in &self.areas {
            let is_apart = at.0 != sheet
                || area.end_row < r1
                || area.start_row > r2
                || area.end_col < c1
                || area.start_col > c2;
            let rows = formulas.get_mut(&(at.0, at.2));
            if !is_apart && rows.is_some_and(|rows| rows.remove(&at.1)) {
                found.push(at);
            }
        }
        columns
    }

    fn find_formulas(&mut self) -> bool {
        if self.formulas.is_some() {
            return true;
        }
        let wb = self.inputs.wb;
        let mut count = 0;
        let mut formulas = BTreeMap::<_, BTreeSet<u32>>::new();
        for (index, sheet) in wb.sheets.iter().enumerate() {
            for (&(row, col), cell) in sheet.cells.busy() {
                let at = (index, row, col);
                // What other tables show is a value for this one, and not worked out again.
                let counts = cell.formula.is_some() && DataTable::of(cell).is_none();
                if !counts || self.replaced.contains(&at) {
                    continue;
                }
                count += 1;
                formulas.entry((index, col)).or_default().insert(row);
                self.areas.extend(cell.array_range.map(|area| (at, area)));
            }
        }
        self.formulas = Some(formulas);
        self.sources = Sources::new(wb);
        self.inputs.spend(count / 4)
    }
}

/// Whether the formula names several sheets at once, or has a name that could.
fn may_span_sheets(expr: &Expr) -> bool {
    match expr {
        Expr::Name(_) => true,
        Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => {
            sheet.as_deref().is_some_and(|name| name.contains(':'))
        }
        Expr::Spilled(expr) | Expr::Unary { expr, .. } => may_span_sheets(expr),
        Expr::Binary { left, rest } => {
            may_span_sheets(left) || rest.iter().any(|(_, right)| may_span_sheets(right))
        }
        Expr::Call { args, .. } => args.iter().any(may_span_sheets),
        _ => false,
    }
}

/// Cells that a formula reads without saying so in a way that the graph can follow: those
/// of a formula that cannot be read, and those of several sheets at once.
/// `read` is the formula if it can be read.
pub(super) fn loose(
    wb: &Workbook,
    at: CellCoord,
    formula: &str,
    read: Option<&Expr>,
) -> Vec<RangeKey> {
    let reads = match read {
        Some(expr)
            if wb.defined_names.is_empty()
                && wb
                    .sheets
                    .get(at.0)
                    .is_none_or(|sheet| sheet.local_names.is_empty())
                && !may_span_sheets(expr) =>
        {
            return Vec::new()
        }
        Some(expr) => {
            let mut reads = Reads::default();
            reads.parsed(wb, at, expr.clone(), 0);
            reads
        }
        None => Reads::of(wb, at, formula),
    };
    let mut ranges = reads.ranges;
    if read.is_some() && reads.functions.is_empty() {
        let mut sheets: Vec<usize> = ranges.iter().map(|range| range.0).collect();
        sheets.sort_unstable();
        sheets.dedup();
        if sheets.len() < 2 {
            return Vec::new();
        }
    }
    ranges.retain(|&(_, r1, c1, ..)| r1 < MAX_EXCEL_ROWS && c1 < MAX_EXCEL_COLS);
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Sheet, SourceFormat};

    /// `count` tables of one cell, each with a formula of its own, and as many fixed arrays.
    fn tables_and_arrays(count: u32) -> Workbook {
        let mut sheet = Sheet::new("Data");
        let mut put = |row: u32, col: u32, formula: String, area: Option<MergedRange>| {
            let cell = Cell {
                value: CellValue::Number(1.),
                formula: Some(formula.into()),
                array_range: area,
                ..Cell::default()
            };
            sheet.set_cell(row, col, cell);
        };
        for index in 0..count {
            let (row, last) = (2 * index, 2 * index + 1);
            put(row, 3, format!("J{}", row + 1), None);
            let body = MergedRange::clamped(last, 3, last, 3);
            put(last, 3, "TABLE(,A1)".into(), Some(body));
            let area = MergedRange::clamped(row, 9, row, 10);
            put(row, 9, "A1+1".into(), Some(area));
        }
        let mut wb = Workbook::new("Tables", SourceFormat::Xlsx);
        wb.sheets.push(sheet);
        wb
    }

    /// Each table looks at all arrays to find what it reads. That counts from the first one on.
    #[test]
    fn what_many_tables_read_is_only_looked_for_as_long_as_there_is_room() {
        for (count, is_all) in [(10, true), (10_000, false)] {
            let mut wb = tables_and_arrays(count);
            let tables = super::super::what_if::tables(&wb);
            assert_eq!(tables.len(), count as usize);
            let mut past = Past::new(&wb, BTreeSet::new(), Vec::new());
            assert!(past.find_formulas());
            assert_eq!(past.areas.len(), count as usize);
            let mut reached = Vec::new();
            assert_eq!(past.find_read(&tables, &mut reached), is_all);
            if is_all {
                assert_eq!(reached.len(), tables.len());
            } else {
                assert_eq!(past.inputs.left, 0);
                assert!(
                    reached.len() <= MAX_WORK / tables.len(),
                    "{}",
                    reached.len()
                );
            }
            // Without its number a formula counts as changed, which is the safe side.
            note(&mut wb, |_| false);
            let source = wb.sheets[0].get_cell(0, 3).unwrap();
            assert!(source.inputs.0 > WAS_OLD, "{count}");
            assert_eq!(source.inputs.1 != 0, is_all, "{count}");
        }
    }
}
