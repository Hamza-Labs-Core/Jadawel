// SPDX-License-Identifier: MPL-2.0
//! Filters whose limits depend on the day or on the numbers in the column.
use chrono::{Datelike, Duration, Months, NaiveDate};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovingKind {
    AboveAverage,
    BelowAverage,
    Yesterday,
    Today,
    Tomorrow,
    LastWeek,
    ThisWeek,
    NextWeek,
    LastMonth,
    ThisMonth,
    NextMonth,
    LastQuarter,
    ThisQuarter,
    NextQuarter,
    LastYear,
    ThisYear,
    NextYear,
    YearToDate,
    /// From 1 to 4, in any year.
    Quarter(u8),
    /// From 1 to 12, in any year.
    Month(u8),
}

impl MovingKind {
    const NAMES: [(Self, &'static str); 18] = [
        (Self::AboveAverage, "aboveAverage"),
        (Self::BelowAverage, "belowAverage"),
        (Self::Yesterday, "yesterday"),
        (Self::Today, "today"),
        (Self::Tomorrow, "tomorrow"),
        (Self::LastWeek, "lastWeek"),
        (Self::ThisWeek, "thisWeek"),
        (Self::NextWeek, "nextWeek"),
        (Self::LastMonth, "lastMonth"),
        (Self::ThisMonth, "thisMonth"),
        (Self::NextMonth, "nextMonth"),
        (Self::LastQuarter, "lastQuarter"),
        (Self::ThisQuarter, "thisQuarter"),
        (Self::NextQuarter, "nextQuarter"),
        (Self::LastYear, "lastYear"),
        (Self::ThisYear, "thisYear"),
        (Self::NextYear, "nextYear"),
        (Self::YearToDate, "yearToDate"),
    ];

    /// Those that are about the time, in the order in which they are offered.
    pub fn periods() -> impl Iterator<Item = Self> {
        let named = Self::NAMES.into_iter().skip(2).map(|(kind, _)| kind);
        named
            .chain((1..=4).map(Self::Quarter))
            .chain((1..=12).map(Self::Month))
    }

    pub(super) fn name(self) -> String {
        match self {
            Self::Quarter(n) => format!("Q{n}"),
            Self::Month(n) => format!("M{n}"),
            _ => {
                let mut names = Self::NAMES.into_iter();
                let name = names.find(|(kind, _)| *kind == self);
                name.map_or("", |(_, name)| name).to_owned()
            }
        }
    }

    pub(super) fn read(name: &str) -> Option<Self> {
        let numbered = |letter: char, most: u8| {
            let number: u8 = name.strip_prefix(letter)?.parse().ok()?;
            (1..=most).contains(&number).then_some(number)
        };
        let mut names = Self::NAMES.into_iter();
        names
            .find(|(_, own)| *own == name)
            .map(|(kind, _)| kind)
            .or_else(|| numbered('Q', 4).map(Self::Quarter))
            .or_else(|| numbered('M', 12).map(Self::Month))
    }

    pub fn is_average(self) -> bool {
        matches!(self, Self::AboveAverage | Self::BelowAverage)
    }

    /// Whether the month alone says it.
    pub(super) fn has_month(self, month: u32) -> Option<bool> {
        match self {
            Self::Quarter(n) => Some((month - 1) / 3 + 1 == u32::from(n)),
            Self::Month(n) => Some(month == u32::from(n)),
            _ => None,
        }
    }

    /// The first day, and the one after the last. A week begins on Sunday, as in Excel.
    pub(super) fn days(self, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        let day = |by: i64| today.checked_add_signed(Duration::days(by));
        let week = |by: i64| {
            let sunday = -i64::from(today.weekday().num_days_from_sunday());
            Some((day(sunday + 7 * by)?, day(sunday + 7 * by + 7)?))
        };
        // From one month to another, counted from this one.
        let months = |from: i32, to: i32| {
            let first = today.with_day(1)?;
            let month = |by: i32| match by {
                by if by < 0 => first.checked_sub_months(Months::new(by.unsigned_abs())),
                by => first.checked_add_months(Months::new(by.unsigned_abs())),
            };
            Some((month(from)?, month(to)?))
        };
        let month = today.month0() as i32;
        let quarter = |by: i32| {
            let first = 3 * by - month % 3;
            months(first, first + 3)
        };
        let year = |by: i32| months(12 * by - month, 12 * by - month + 12);
        match self {
            Self::Yesterday => Some((day(-1)?, day(0)?)),
            Self::Today => Some((day(0)?, day(1)?)),
            Self::Tomorrow => Some((day(1)?, day(2)?)),
            Self::LastWeek => week(-1),
            Self::ThisWeek => week(0),
            Self::NextWeek => week(1),
            Self::LastMonth => months(-1, 0),
            Self::ThisMonth => months(0, 1),
            Self::NextMonth => months(1, 2),
            Self::LastQuarter => quarter(-1),
            Self::ThisQuarter => quarter(0),
            Self::NextQuarter => quarter(1),
            Self::LastYear => year(-1),
            Self::ThisYear => year(0),
            Self::NextYear => year(1),
            Self::YearToDate => Some((year(0)?.0, day(1)?)),
            _ => None,
        }
    }
}

/// `from` and `to` are the limits from when the filter was applied: the average, or the first
/// day and the one after the last.
#[derive(Debug, Clone, PartialEq)]
pub struct MovingRule {
    pub kind: MovingKind,
    pub from: Option<f64>,
    pub to: Option<f64>,
}

impl MovingRule {
    pub fn new(kind: MovingKind) -> Self {
        Self {
            kind,
            from: None,
            to: None,
        }
    }

    /// `None` when the limits are not known.
    pub(super) fn matches(&self, number: Option<f64>, date_1904: bool) -> Option<bool> {
        if matches!(self.kind, MovingKind::Quarter(_) | MovingKind::Month(_)) {
            let day = number.and_then(|n| crate::hijri::excel_serial_to_date_parts(n, date_1904));
            let found = day.and_then(|(_, month, _)| self.kind.has_month(month));
            return Some(found.unwrap_or(false));
        }
        let from = self.from?;
        match self.kind {
            MovingKind::AboveAverage => Some(number.is_some_and(|n| n > from)),
            MovingKind::BelowAverage => Some(number.is_some_and(|n| n < from)),
            _ => {
                let to = self.to?;
                Some(number.is_some_and(|n| n >= from && n < to))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn periods_begin_and_end_on_the_right_days() {
        use MovingKind as M;
        // A Wednesday.
        let today = day(2026, 1, 14);
        for (kind, from, to) in [
            (M::Yesterday, day(2026, 1, 13), day(2026, 1, 14)),
            (M::ThisWeek, day(2026, 1, 11), day(2026, 1, 18)),
            (M::LastWeek, day(2026, 1, 4), day(2026, 1, 11)),
            (M::LastMonth, day(2025, 12, 1), day(2026, 1, 1)),
            (M::NextMonth, day(2026, 2, 1), day(2026, 3, 1)),
            (M::LastQuarter, day(2025, 10, 1), day(2026, 1, 1)),
            (M::ThisQuarter, day(2026, 1, 1), day(2026, 4, 1)),
            (M::LastYear, day(2025, 1, 1), day(2026, 1, 1)),
            (M::NextYear, day(2027, 1, 1), day(2028, 1, 1)),
            (M::YearToDate, day(2026, 1, 1), day(2026, 1, 15)),
        ] {
            assert_eq!(kind.days(today), Some((from, to)), "{kind:?}");
        }
        assert_eq!(
            M::LastMonth.days(day(2026, 3, 31)).unwrap().0,
            day(2026, 2, 1)
        );
    }

    #[test]
    fn every_kind_is_read_as_it_is_written() {
        let averages = [MovingKind::AboveAverage, MovingKind::BelowAverage];
        for kind in averages.into_iter().chain(MovingKind::periods()) {
            assert_eq!(MovingKind::read(&kind.name()), Some(kind));
        }
        for name in ["", "Q5", "Q0", "M13", "null"] {
            assert_eq!(MovingKind::read(name), None);
        }
    }
}
