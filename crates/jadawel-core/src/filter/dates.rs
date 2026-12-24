// SPDX-License-Identifier: MPL-2.0
//! Dates in a list of values: whole years, months or days.
use crate::model::{Cell, CellValue, Workbook};
use std::collections::BTreeSet;

/// A year, a month of it, or a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateGroup {
    pub year: i32,
    pub month: Option<u32>,
    pub day: Option<u32>,
}

impl DateGroup {
    /// The day of a cell with a date. `None` for a time alone and for other calendars, whose
    /// months are not those that a file can name.
    pub fn of(wb: &Workbook, cell: &Cell) -> Option<Self> {
        let CellValue::Number(n) = cell.value else {
            return None;
        };
        let code = wb.format_code_for(cell.style_id)?;
        if !is_date(code) {
            return None;
        }
        let (year, month, day) = crate::hijri::excel_serial_to_date_parts(n, wb.date_1904)?;
        Some(Self {
            year,
            month: Some(month),
            day: Some(day),
        })
    }

    /// The month of a day, or the year of a month.
    pub fn parent(self) -> Option<Self> {
        match (self.month, self.day) {
            (Some(_), Some(_)) => Some(Self { day: None, ..self }),
            (Some(_), None) => Some(Self {
                month: None,
                ..self
            }),
            _ => None,
        }
    }

    /// Whether the day, its month or its year is in the list.
    pub fn is_in(self, list: &BTreeSet<Self>) -> bool {
        let mut next = Some(self);
        while let Some(group) = next {
            if list.contains(&group) {
                return true;
            }
            next = group.parent();
        }
        false
    }

    pub(super) fn read(node: roxmltree::Node<'_, '_>) -> Option<Self> {
        let number = |name: &str| node.attribute(name)?.parse::<u32>().ok();
        let year = node.attribute("year")?.parse().ok()?;
        let month = || number("month").filter(|n| (1..=12).contains(n));
        let day = || number("day").filter(|n| (1..=31).contains(n));
        let (month, day) = match node.attribute("dateTimeGrouping")? {
            "year" => (None, None),
            "month" => (Some(month()?), None),
            "day" => (Some(month()?), Some(day()?)),
            // Hours and less are kept, but not understood.
            _ => return None,
        };
        Some(Self { year, month, day })
    }

    pub(super) fn xml(self) -> String {
        let part = |name: &str, value: Option<u32>| {
            value.map_or(String::new(), |n| format!(r#" {name}="{n}""#))
        };
        let grouping = match (self.month, self.day) {
            (None, _) => "year",
            (_, None) => "month",
            _ => "day",
        };
        format!(
            r#"<dateGroupItem year="{}"{}{} dateTimeGrouping="{grouping}"/>"#,
            self.year,
            part("month", self.month),
            part("day", self.day)
        )
    }
}

/// Whether a number format shows a day of the Gregorian calendar.
pub fn is_date(code: &str) -> bool {
    if !crate::numfmt::is_date_time_format(code) || crate::numfmt::is_hijri(code) {
        return false;
    }
    let mut quoted = false;
    let mut in_brackets = false;
    let mut letters = String::new();
    for c in code.to_ascii_lowercase().chars() {
        match c {
            '"' => quoted = !quoted,
            '[' => in_brackets = true,
            ']' => in_brackets = false,
            c if !quoted && !in_brackets => letters.push(c),
            _ => {}
        }
    }
    let has = |c: char| letters.contains(c);
    // An m beside hours or seconds stands for minutes.
    has('y') || has('d') || (has('m') && !has('h') && !has('s'))
}
