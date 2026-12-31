// SPDX-License-Identifier: MPL-2.0
//! Timelines: cards that filter pivot tables by the days of a date field. A timeline is a
//! slicer that shows periods and not items. It keeps the days that somebody chose, and the
//! filter of its pivot tables has the dates of the source on those days.
use crate::hijri::{excel_serial_to_gregorian, parse_iso_datetime_to_serial};
use crate::model::{MergedRange, Workbook};
use crate::pivot_show::{key, Key};
use crate::{CellValue, Sheet};
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use std::collections::BTreeSet;

/// How many periods a card lists.
const MAX_PERIODS: usize = 10_000;

/// How long the periods of a timeline are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineLevel {
    Years,
    Quarters,
    Months,
    Days,
}

impl TimelineLevel {
    /// From the longest to the shortest, as files number them.
    pub const ALL: [Self; 4] = [Self::Years, Self::Quarters, Self::Months, Self::Days];

    pub(crate) fn of(number: &str) -> Option<Self> {
        Self::ALL.get(number.parse::<usize>().ok()?).copied()
    }

    /// The first day of the period with this day.
    pub(crate) fn first(self, day: NaiveDate) -> NaiveDate {
        let month = match self {
            Self::Years => 1,
            Self::Quarters => day.month0() / 3 * 3 + 1,
            Self::Months => day.month(),
            Self::Days => return day,
        };
        NaiveDate::from_ymd_opt(day.year(), month, 1).unwrap_or(day)
    }

    /// The last day of the period with this day.
    pub(crate) fn last(self, day: NaiveDate) -> NaiveDate {
        let first = self.first(day);
        let months = match self {
            Self::Years => 12,
            Self::Quarters => 3,
            Self::Months => 1,
            Self::Days => return day,
        };
        let after = first.month0() + months;
        let year = first.year() + (after / 12) as i32;
        let next = NaiveDate::from_ymd_opt(year, after % 12 + 1, 1);
        next.and_then(|next| next.pred_opt()).unwrap_or(day)
    }

    /// Such as `2026`, `2026-Q1`, `2026-03` or `2026-03-05`.
    pub(crate) fn name(self, day: NaiveDate) -> String {
        let (year, month) = (day.year(), day.month());
        match self {
            Self::Years => format!("{year:04}"),
            Self::Quarters => format!("{year:04}-Q{}", day.month0() / 3 + 1),
            Self::Months => format!("{year:04}-{month:02}"),
            Self::Days => format!("{year:04}-{month:02}-{:02}", day.day()),
        }
    }
}

/// What makes a timeline of a slicer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dates {
    pub level: TimelineLevel,
    /// The first and the last day that are chosen. `None` has all of them.
    pub range: Option<(NaiveDate, NaiveDate)>,
}

impl Dates {
    /// Whether a period has a day that is chosen.
    pub fn has(&self, period: NaiveDate) -> bool {
        self.range.is_none_or(|(first, last)| {
            self.level.first(period) <= last && first <= self.level.last(period)
        })
    }
}

/// The day of a value, if it is one.
pub(crate) fn day_of(v: &CellValue, date_1904: bool) -> Option<NaiveDate> {
    match v {
        CellValue::Number(n) => excel_serial_to_gregorian(*n, date_1904),
        _ => None,
    }
}

/// The first day of each period that has a date of the source, sorted.
pub(crate) fn periods<'a>(
    values: impl Iterator<Item = &'a CellValue>,
    level: TimelineLevel,
    date_1904: bool,
) -> Vec<NaiveDate> {
    let days = values.filter_map(|v| day_of(v, date_1904));
    let all: BTreeSet<NaiveDate> = days.map(|day| level.first(day)).collect();
    all.into_iter().take(MAX_PERIODS).collect()
}

/// The names of the items of a column that are dates on these days, as a filter has them.
pub(crate) fn names_between(
    source: &Sheet,
    area: MergedRange,
    column: u32,
    (first, last): (NaiveDate, NaiveDate),
    date_1904: bool,
) -> Vec<String> {
    let rows = area.start_row + 1..=area.end_row;
    let values = rows.filter_map(|r| source.get_cell(r, column).map(|cell| &cell.value));
    let is_in = |v: &&CellValue| {
        let day = day_of(v, date_1904);
        day.is_some_and(|day| (first..=last).contains(&day))
    };
    let keys: BTreeSet<Key> = values.filter(is_in).map(key).collect();
    keys.into_iter().map(|(_, _, name)| name).collect()
}

/// Whether a column of a source has dates and nothing else that a timeline cannot show.
pub(crate) fn has_dates(wb: &Workbook, source: &Sheet, area: MergedRange, column: u32) -> bool {
    let rows = area.start_row + 1..=area.end_row;
    let cells = rows.filter_map(|r| source.get_cell(r, column));
    let mut cells = cells.filter(|cell| !cell.value.is_empty()).peekable();
    cells.peek().is_some()
        && cells.all(|cell| {
            let code = wb.format_code_for(cell.style_id);
            day_of(&cell.value, wb.date_1904).is_some()
                && code.is_some_and(crate::numfmt::is_calendar_date)
        })
}

/// A day as files have it.
pub(crate) fn iso(day: NaiveDate) -> String {
    format!("{}T00:00:00", day.format("%Y-%m-%d"))
}

/// The day of a text such as `2026-03-05T00:00:00`.
pub(crate) fn read_iso(text: &str) -> Option<NaiveDate> {
    let day = text.split(['T', ' ']).next()?;
    NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d").ok()
}

/// A date with its time as a list of items has it. `None` if it would be another number when
/// it is read again.
pub(crate) fn iso_of_serial(serial: f64, date_1904: bool) -> Option<String> {
    let day = excel_serial_to_gregorian(serial, date_1904)?;
    let seconds = (serial.fract() * 86_400.0).round() as i64;
    let time: NaiveDateTime = day.and_hms_opt(0, 0, 0)?;
    let time = time.checked_add_signed(Duration::seconds(seconds))?;
    let text = time.format("%Y-%m-%dT%H:%M:%S").to_string();
    let again = parse_iso_datetime_to_serial(&text, date_1904)?;
    let same = key(&CellValue::Number(again)) == key(&CellValue::Number(serial));
    same.then_some(text)
}
