// SPDX-License-Identifier: MPL-2.0
//! Formulas over several sheets, such as `SUM(Jan:Mar!B2)`. For what is worked out, each
//! sheet gives an argument of its own: `SUM(Jan!B2,Feb!B2,Mar!B2)`. So the formula depends on
//! these cells like any other one. Its text stays.
use std::ops::RangeInclusive;

use super::ast::Expr;
use crate::model::Workbook;

/// The functions that take such a reference, as Microsoft lists them in "Create a 3-D
/// reference to the same cell range on multiple worksheets". Others keep the result of the
/// file.
const FUNCTIONS: &[&str] = &[
    "AVERAGE", "AVERAGEA", "COUNT", "COUNTA", "HSTACK", "MAX", "MAXA", "MIN", "MINA", "PRODUCT",
    "STDEV", "STDEVA", "STDEVP", "STDEVPA", "SUM", "VAR", "VARA", "VARP", "VARPA", "VSTACK",
];

/// The parser depth for a name that stands for such a reference.
const NAME_DEPTH: usize = 64;

/// How many arguments one formula may get, and all formulas of a workbook together.
pub(super) const MOST_IN_FORMULA: usize = 4_096;
pub(super) const MOST_IN_WORKBOOK: usize = 2_000_000;

pub(super) fn takes_sheets(function: &str) -> bool {
    FUNCTIONS.contains(&function)
}

/// Put a reference for each sheet in the place of those to several sheets. One with an end
/// that is not there stays, and so does one with a sheet whose cells could not be read. The
/// result is not known then. `sheet` is where the names are looked up, `own` are those that
/// the formula gives itself, and `left` is how many more arguments there may be.
pub(super) fn spread(
    wb: &Workbook,
    sheet: usize,
    args: &mut Vec<Expr>,
    is_own: impl Fn(&str) -> bool,
    left: &mut usize,
) {
    let several = |arg: &Expr| match arg {
        Expr::Name(name) if is_own(name) => None,
        Expr::Name(name) => {
            let (_, def) = wb.resolve_name(sheet, name)?;
            let is_candidate = def.contains(':') && def.contains('!');
            let def = is_candidate.then(|| wb.parse_formula(def, NAME_DEPTH).ok())??;
            Some((sheets_of(wb, &def)?, def))
        }
        arg => Some((sheets_of(wb, arg)?, arg.clone())),
    };
    let found: Vec<_> = args.iter().map(several).collect();
    if found.iter().all(Option::is_none) {
        return;
    }
    let old = std::mem::take(args);
    for (arg, found) in old.into_iter().zip(found) {
        match found {
            Some((sheets, reference)) if sheets.clone().count() <= *left => {
                *left -= sheets.clone().count();
                args.extend(sheets.map(|index| on_sheet(&reference, &wb.sheets[index].name)));
            }
            _ => args.push(arg),
        }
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
    use crate::model::{Sheet, SourceFormat};

    fn book() -> Workbook {
        let mut wb = Workbook::new("Book", SourceFormat::Xlsx);
        for name in ["Total", "Jan", "Feb", "Mar"] {
            wb.sheets.push(Sheet::new(name));
        }
        wb
    }

    /// The sheets of the arguments, in order.
    fn sheets(wb: &Workbook, formula: &str, left: &mut usize) -> Vec<String> {
        let mut expr = wb.parse_formula(formula, 64).unwrap();
        tables::resolve_one(wb, (0, 0, 0), &mut expr, left);
        let Expr::Call { args, .. } = expr else {
            panic!("{formula}");
        };
        let sheet = |arg: Expr| match arg {
            Expr::CellRef { sheet, .. } | Expr::RangeRef { sheet, .. } => sheet.unwrap_or_default(),
            other => format!("{other:?}"),
        };
        args.into_iter().map(sheet).collect()
    }

    #[test]
    fn each_sheet_gives_an_argument() {
        let mut wb = book();
        let mut left = 100;
        let found = sheets(&wb, "SUM(A1,Jan:Mar!B2,Feb!C1)", &mut left);
        assert_eq!(found, ["", "Jan", "Feb", "Mar", "Feb"]);
        assert_eq!(left, 97);
        assert_eq!(sheets(&wb, "MEDIAN(Jan:Mar!B2)", &mut left), ["Jan:Mar"]);
        // The number of one that nobody could read is not known.
        wb.sheets[2].is_unread = true;
        assert_eq!(sheets(&wb, "SUM(Jan:Mar!B2)", &mut left), ["Jan:Mar"]);
        assert_eq!(
            sheets(&wb, "SUM(Total:Jan!B2)", &mut left),
            ["Total", "Jan"]
        );
    }

    #[test]
    fn there_is_a_most_for_all_formulas_together() {
        let wb = book();
        let mut left = 5;
        assert_eq!(sheets(&wb, "SUM(Jan:Mar!B2)", &mut left).len(), 3);
        assert_eq!(sheets(&wb, "SUM(Jan:Mar!B2)", &mut left), ["Jan:Mar"]);
        assert_eq!(sheets(&wb, "SUM(Jan:Feb!B2)", &mut left).len(), 2);
        assert_eq!(left, 0);
    }
}
