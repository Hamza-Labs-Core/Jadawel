// SPDX-License-Identifier: MPL-2.0
//! References to tables (`Sales[Amount]`, `[@Price]`, `Sales`) as plain ranges. A formula
//! keeps its text. Only what is worked out reads cells, so every function takes a table.
use std::collections::HashMap;
use std::ops::Range;

use crate::formula::ast::{CellCoord, Expr, INSIDE};
use crate::formula::over_sheets::{self, Allowance};
use crate::model::Workbook;
use crate::table::{column_text, Table};
use crate::table_xml::{scan_balanced_brackets, sref_parts, SrefItem};

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())
}

/// Which of these columns a reference means with `name`. What is typed is what the header shows,
/// and that goes first. Files can have `_x000a_` in it.
pub(crate) fn column_named<'a>(
    columns: impl Iterator<Item = &'a str> + Clone,
    name: &str,
) -> Option<usize> {
    let find = |name: &str| columns.clone().position(|c| same(&column_text(c), name));
    find(name).or_else(|| find(&column_text(name)))
}

/// Which columns of a table go away, and what references found in it before.
#[derive(Debug)]
pub struct DeletedColumns {
    /// The places and texts of all columns, by their text in small letters.
    before: HashMap<String, Vec<(usize, String)>>,
    deleted: Range<usize>,
}

impl DeletedColumns {
    /// The `deleted` ones among all `columns`, which are in the order of the table.
    pub(crate) fn new<'a>(columns: impl Iterator<Item = &'a str>, deleted: Range<usize>) -> Self {
        let mut before: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        for (index, name) in columns.enumerate() {
            let text = column_text(name).into_owned();
            let same_key = before.entry(text.to_lowercase()).or_default();
            same_key.push((index, text));
        }
        Self { before, deleted }
    }

    /// Whether a reference with `name` meant one of them. It finds the same column as
    /// [`column_named`], but does not look at each one for every reference.
    pub(crate) fn has(&self, name: &str) -> bool {
        let find = |name: &str| {
            let columns = self.before.get(&name.to_lowercase())?;
            let found = columns.iter().find(|(_, text)| same(text, name));
            found.map(|(index, _)| *index)
        };
        let found = find(name).or_else(|| find(&column_text(name)));
        found.is_some_and(|index| self.deleted.contains(&index))
    }
}

/// The sheet of a table, and its place among the tables there.
type Place = (usize, usize);

/// The names that the tables of a workbook have at some time, to see later which one a reference
/// meant.
#[derive(Debug)]
pub struct TableNames {
    /// The places of all tables with each of their two names, by that name in small
    /// letters.
    before: HashMap<String, Vec<(Place, String)>>,
}

impl TableNames {
    pub(crate) fn new(wb: &Workbook) -> Self {
        let mut before: HashMap<String, Vec<(Place, String)>> = HashMap::new();
        for (on, sheet) in wb.sheets.iter().enumerate() {
            for (index, table) in sheet.tables.iter().enumerate() {
                for name in [&table.name, &table.display_name] {
                    let same_key = before.entry(name.to_lowercase()).or_default();
                    same_key.push(((on, index), name.clone()));
                }
            }
        }
        Self { before }
    }

    /// The table that a reference with `name` meant. It is the one that [`named`] finds.
    pub(crate) fn find(&self, name: &str) -> Option<Place> {
        let tables = self.before.get(&name.to_lowercase())?;
        let found = tables.iter().find(|(_, own)| same(own, name));
        found.map(|(place, _)| *place)
    }
}

/// The first row and column, and the last ones, that `spec` (`[Amount]`) means in `table`
/// for a formula in `row`.
pub(crate) fn cells(table: &Table, row: u32, spec: &str) -> Option<(u32, u32, u32, u32)> {
    let this_row = || table.is_data_row(row).then_some((row, row));
    if spec == "[@]" {
        let (first, last) = this_row()?;
        return Some((first, table.range.start_col, last, table.range.end_col));
    }
    let mut parts = Vec::new();
    let mut columns: Vec<u32> = Vec::new();
    for (index, (before, item)) in sref_parts(spec)?.into_iter().enumerate() {
        // A comma comes after each part of the table, and a colon between two columns. Columns
        // that are apart are two references.
        let is_first = index == 0 && matches!(before, "" | "@");
        match item {
            SrefItem::Column(name) => {
                let wanted = if columns.is_empty() { "," } else { ":" };
                if !is_first && before != wanted {
                    return None;
                }
                let names = table.columns.iter().map(|c| c.name.as_str());
                let index = column_named(names, &name)?;
                columns.push(table.range.start_col + index as u32);
            }
            SrefItem::Special(part) => {
                if !columns.is_empty() || !(is_first || before == ",") {
                    return None;
                }
                parts.push(part.to_ascii_lowercase());
            }
        }
    }
    let part = |name: &str| match name {
        "#data" => table.data_row_bounds(),
        "#all" => Some((table.range.start_row, table.range.end_row)),
        "#headers" => {
            let row = table.range.start_row;
            table.header_row.then_some((row, row))
        }
        "#totals" => {
            let row = table.range.end_row;
            table.total_row.then_some((row, row))
        }
        "#this row" => this_row(),
        _ => None,
    };
    let names: Vec<&str> = parts.iter().map(String::as_str).collect();
    let (first, last) = match names.as_slice() {
        _ if spec.starts_with("[@") => this_row().filter(|_| names.is_empty())?,
        [] => table.data_row_bounds()?,
        [one] => part(one)?,
        // Only these are one block.
        ["#headers", "#data"] | ["#data", "#headers"] => (part("#headers")?.0, part("#data")?.1),
        ["#data", "#totals"] | ["#totals", "#data"] => (part("#data")?.0, part("#totals")?.1),
        _ => return None,
    };
    let (left, right) = match columns.as_slice() {
        [] => (table.range.start_col, table.range.end_col),
        [one] => (*one, *one),
        [a, b] => (*a.min(b), *a.max(b)),
        _ => return None,
    };
    Some((first, left, last, right))
}

fn named<'a>(wb: &'a Workbook, at: CellCoord, name: &str) -> Option<(usize, &'a Table)> {
    if name.is_empty() {
        let sheet = wb.sheets.get(at.0)?;
        return Some((at.0, sheet.table_at(at.1, at.2)?));
    }
    wb.sheets.iter().enumerate().find_map(|(index, sheet)| {
        let table = sheet
            .tables
            .iter()
            .find(|t| same(&t.name, name) || same(&t.display_name, name))?;
        Some((index, table))
    })
}

/// The range that a reference in the cell `at` means, or nothing when it means none.
fn range(wb: &Workbook, at: CellCoord, name: &str, spec: &str) -> Option<Expr> {
    let (index, table) = named(wb, at, name)?;
    // `Sales[Units]:Sales[Amount]` has a second one after a colon.
    let end = scan_balanced_brackets(spec, 0)?;
    let (spec, more) = spec.split_at(end);
    let (mut start_row, mut start_col, mut end_row, mut end_col) = cells(table, at.1, spec)?;
    if let Some(more) = more.strip_prefix(':') {
        let (name, spec) = more.split_at(more.find('[')?);
        let (other, table) = named(wb, at, name)?;
        if other != index {
            return None;
        }
        let (top, left, bottom, right) = cells(table, at.1, spec)?;
        (start_row, start_col) = (start_row.min(top), start_col.min(left));
        (end_row, end_col) = (end_row.max(bottom), end_col.max(right));
    } else if !more.trim().is_empty() {
        return None;
    }
    let sheet = (index != at.0).then(|| wb.sheets[index].name.clone());
    let is_one = (start_row, start_col) == (end_row, end_col);
    Some(if is_one && spec.starts_with("[@") {
        Expr::CellRef {
            sheet,
            row: start_row,
            col: start_col,
        }
    } else {
        Expr::RangeRef {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        }
    })
}

/// Limit chains, including circular names.
pub(crate) const MAX_NAMES: usize = 8;

/// A name keeps its sheet scope, but its relative axes always count from the
/// original caller, including through aliases. Follow aliases before a function
/// decides whether its argument is a reference (possibly to several sheets).
pub(super) fn parse_name(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
    depth: usize,
) -> Option<(usize, Expr)> {
    let (mut scope, mut text) = wb.resolve_name(at.0, name)?;
    for _ in 0..MAX_NAMES {
        let shifted = crate::edit::shift_defined_name(text, at.1.into(), at.2.into());
        let expr = wb.parse_formula(&shifted, depth).ok()?;
        if let Expr::Name(alias) = &expr {
            if let Some(next) = wb.resolve_name(scope, alias) {
                (scope, text) = next;
                continue;
            }
        }
        return Some((scope, expr));
    }
    None
}

/// Resolve the references in a name just as in a formula at the same position.
pub(super) fn definition(
    wb: &Workbook,
    at: CellCoord,
    name: &str,
    depth: usize,
) -> Option<(usize, Expr)> {
    let (scope, mut expr) = parse_name(wb, at, name, depth)?;
    resolve(wb, (scope, at.1, at.2), &mut expr);
    Some((scope, expr))
}

/// Put ranges in the place of table references and of those to several sheets. One that means
/// nothing stays, so the cell keeps the result it was saved with.
pub(super) fn resolve(wb: &Workbook, at: CellCoord, expr: &mut Expr) {
    resolve_part(wb, at, expr, &mut Allowance::for_part());
}

/// The same for one of all the formulas in a workbook. An older array formula has `cells`
/// cells. `allowance` is what they may take for references to several sheets.
pub(super) fn resolve_one(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    cells: usize,
    allowance: &mut Allowance,
) {
    allowance.begin(cells);
    resolve_part(wb, at, expr, allowance);
}

pub(super) fn resolve_part(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    allowance: &mut Allowance,
) {
    resolve_beside(wb, at, expr, &mut Vec::new(), allowance);
}

/// What stands for a name that cannot be worked out here, so that the cell keeps its result.
/// No table has such a reference.
pub(super) const NOT_KNOWN: &str = "";

/// A name of `LET` or `LAMBDA` without what a file puts before it.
pub(super) fn plain(name: &str) -> &str {
    let plain = name.strip_prefix("_xlpm.");
    plain
        .or_else(|| name.strip_prefix("_xlop."))
        .unwrap_or(name)
}

/// The names that `LET` gives in a formula. They win over a table with the same name.
pub(crate) fn let_names(expr: &Expr, found: &mut Vec<String>) {
    match expr {
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => let_names(expr, found),
        Expr::Binary { left, rest } => {
            let_names(left, found);
            for (_, right) in rest {
                let_names(right, found);
            }
        }
        Expr::Call { name, args } => {
            for (index, arg) in args.iter().enumerate() {
                match arg {
                    Expr::Name(own) if name == "LET" && gives_name(index, args.len()) => {
                        found.push(own.clone());
                    }
                    _ => let_names(arg, found),
                }
            }
        }
        _ => {}
    }
}

/// Whether an argument of `LET` is a name that the next one gives a value.
pub(super) fn gives_name(index: usize, count: usize) -> bool {
    index.is_multiple_of(2) && index + 1 < count
}

/// Mark a name of `LET` or `LAMBDA`, so that nothing looks for it in the workbook later.
fn mark(name: &mut String) {
    if !name.ends_with(INSIDE) {
        name.push(INSIDE);
    }
}

/// `own` has the names that a `LET` or `LAMBDA` around this part gives.
fn resolve_beside(
    wb: &Workbook,
    at: CellCoord,
    expr: &mut Expr,
    own: &mut Vec<String>,
    allowance: &mut Allowance,
) {
    match expr {
        Expr::StructuredRef(raw) => {
            let found = raw
                .find('[')
                .and_then(|split| range(wb, at, raw[..split].trim(), &raw[split..]));
            if let Some(found) = found {
                *expr = found;
            }
        }
        Expr::Name(name) => {
            if own.iter().any(|n| same(n, plain(name))) {
                mark(name);
                return;
            }
            match wb.resolve_name(at.0, name) {
                Some((scope, def)) => {
                    if !allowance.has_room_for(wb, (scope, at.1, at.2), name, def) {
                        *expr = Expr::StructuredRef(NOT_KNOWN.into());
                    }
                }
                None => {
                    if let Some(found) = range(wb, at, name, "[]") {
                        *expr = found;
                    }
                }
            }
        }
        Expr::Unary { expr, .. } | Expr::Spilled(expr) => {
            resolve_beside(wb, at, expr, own, allowance);
        }
        Expr::Binary { left, rest } => {
            resolve_beside(wb, at, left, own, allowance);
            for (_, right) in rest {
                resolve_beside(wb, at, right, own, allowance);
            }
        }
        Expr::Call { name, args } => {
            let known = own.len();
            let count = args.len();
            let mut next = None;
            for (index, arg) in args.iter_mut().enumerate() {
                if name == "LET" && gives_name(index, count) {
                    if let Expr::Name(given) = arg {
                        next = Some(plain(given).to_owned());
                        mark(given);
                        continue;
                    }
                }
                if name == "LAMBDA" && index + 1 < count {
                    if let Expr::Name(given) = arg {
                        own.push(plain(given).to_owned());
                        mark(given);
                        continue;
                    }
                }
                resolve_beside(wb, at, arg, own, allowance);
                // Its own value does not know the name yet.
                own.extend(next.take());
            }
            own.truncate(known);
            if over_sheets::takes_sheets(name) {
                let is_own = |name: &str| name.ends_with(INSIDE);
                over_sheets::spread(wb, at, name, args, is_own, allowance);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each reference breaks with its own column only, and finds it again if it stays.
    #[test]
    fn a_deleted_column_is_the_one_that_references_found() {
        let names = [
            "K",
            "k",
            "\u{212a}",
            "_x212A_",
            "_x212a_",
            "_X212A_",
            "_x004B_",
            "_x004b_",
            "_x005F_x004B_",
            "_x005F_x212A_",
            "K_X0041_",
            "\u{212a}_x0041_",
            "_x212A__X0041_",
            "\u{212a}A",
            "\u{3a3}\u{3a3}",
            "\u{3c3}\u{3c2}",
            "Two",
        ];
        for first in names {
            for second in names {
                let columns = [first, "Two", second];
                for deleted in [0..1, 1..2, 2..3, 0..2, 1..3] {
                    let gone = DeletedColumns::new(columns.into_iter(), deleted.clone());
                    let left: Vec<usize> = (0..3).filter(|at| !deleted.contains(at)).collect();
                    for name in names {
                        let before = column_named(columns.into_iter(), name);
                        let is_gone = before.is_some_and(|at| deleted.contains(&at));
                        assert_eq!(gone.has(name), is_gone, "{name} in {columns:?}");
                        if !is_gone {
                            let after = column_named(left.iter().map(|&at| columns[at]), name);
                            let after = after.map(|at| left[at]);
                            assert_eq!(after, before, "{name} in {columns:?}");
                        }
                    }
                }
            }
        }
    }
}
