// SPDX-License-Identifier: MPL-2.0
//! References to several sheets at once, such as `'Jan 1:Mar 3'!B2`, when one of the two
//! sheets that they name is renamed or deleted.
use super::{cut::same_name, format_sheet_qualifier};

/// What happened to a sheet.
#[derive(Clone, Copy)]
pub(super) enum SheetChange<'a> {
    /// Its new name.
    Renamed(&'a str),
    /// The place that it had.
    Deleted(usize),
}

/// What becomes of the sheets of a reference.
#[derive(Debug, PartialEq)]
pub(super) enum Ends {
    Same,
    /// With the sign before the cells.
    Now(String),
    Gone,
}

/// Follow the sheet `old`. The sheets that are there now have these `names`. In place of a
/// deleted one comes the next sheet on the way to the other end.
pub(super) fn follow(
    names: &[String],
    old: &str,
    change: SheetChange<'_>,
    first: &str,
    last: &str,
) -> Ends {
    // `'[1]Jan:Mar'!B2` and `'C:\Files\[b.xlsx]S'!A1` belong to another workbook.
    let is_elsewhere = |name: &str| name.contains(['[', ']', '\\', '/']);
    if is_elsewhere(first) || is_elsewhere(last) {
        return Ends::Same;
    }
    let is_old = [first, last].map(|name| same_name(name, old));
    if is_old == [false, false] {
        return Ends::Same;
    }
    let place = match change {
        SheetChange::Renamed(new) => {
            let [a, b] =
                [(first, is_old[0]), (last, is_old[1])]
                    .map(|(name, is_old)| if is_old { new } else { name });
            return Ends::Now(prefix(a, b));
        }
        SheetChange::Deleted(place) => place,
    };
    if is_old == [true, true] {
        return Ends::Gone;
    }
    let other = if is_old[0] { last } else { first };
    let Some(end) = names.iter().position(|name| same_name(name, other)) else {
        return Ends::Same;
    };
    // The sheets after the deleted one have moved up by one place.
    let next = if end >= place { place } else { place - 1 };
    let next = &names[next];
    Ends::Now(if is_old[0] {
        prefix(next, &names[end])
    } else {
        prefix(&names[end], next)
    })
}

fn prefix(first: &str, last: &str) -> String {
    if same_name(first, last) {
        return format_sheet_qualifier(first);
    }
    let needs_quotes = |name| format_sheet_qualifier(name).starts_with('\'');
    if needs_quotes(first) || needs_quotes(last) {
        format!(
            "'{}:{}'!",
            first.replace('\'', "''"),
            last.replace('\'', "''")
        )
    } else {
        format!("{first}:{last}!")
    }
}
