// SPDX-License-Identifier: MPL-2.0
//! Functions for dates, times and working days. A day is counted as Excel does from 1900,
//! where 60 is 29 February 1900, a day that never was, and 1 is a Sunday. Books that count
//! from 1904 are moved to it and back.
mod financial;
use super::lookup::Attempt;
use super::*;
use chrono::{Datelike, NaiveDate};

/// 31 December 9999.
const LAST_DAY: i64 = 2_958_465;
/// The first day of books that count from 1904.
const DAY_1904: i64 = 1_462;
/// 1 January 1930.
const DAY_1930: i64 = 10_959;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// Words of the names that months have in Arabic, also in the Levant and North Africa.
const ARABIC_MONTHS: &[&str] = &[
    "يناير",
    "فبراير",
    "مارس",
    "أبريل",
    "إبريل",
    "ابريل",
    "مايو",
    "يونيو",
    "يونيه",
    "يوليو",
    "يوليه",
    "أغسطس",
    "سبتمبر",
    "أكتوبر",
    "نوفمبر",
    "ديسمبر",
    "شباط",
    "آذار",
    "نيسان",
    "أيار",
    "حزيران",
    "تموز",
    "آب",
    "أيلول",
    "كانون",
    "تشرين",
    "الأول",
    "الاول",
    "الثاني",
    "جانفي",
    "فيفري",
    "أفريل",
    "ماي",
    "جوان",
    "جويلية",
    "أوت",
    "يوليوز",
    "غشت",
    "شتنبر",
    "نونبر",
    "دجنبر",
];

/// What a text says where a number is expected.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Meant {
    Number(f64),
    /// Only text, in every country.
    Text,
    /// It depends on the country, or on what Excel takes for a date.
    Unsure,
}

/// The day and the time of day that a text says.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Moment {
    day: Option<i64>,
    time: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Said {
    Moment(Moment),
    Text,
    Unsure,
}

/// A text with Arabic or Persian digits, with the digits 0 to 9 in their place.
pub(super) fn plain_digits(text: &str) -> Option<String> {
    let digit = |c: char| match c {
        '\u{660}'..='\u{669}' => char::from_digit(c as u32 - 0x660, 10),
        '\u{6F0}'..='\u{6F9}' => char::from_digit(c as u32 - 0x6F0, 10),
        _ => None,
    };
    text.contains(|c| digit(c).is_some())
        .then(|| text.chars().map(|c| digit(c).unwrap_or(c)).collect())
}

/// Where a text is read.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reads {
    /// Where a date is expected. A word can be a month in any language.
    Date,
    /// Beside others, such as `item 5`. Whether they can be a date is asked later.
    Any,
}

/// The number that the text of a cell or a condition is, also as a percentage, a date or a
/// time.
pub(super) fn read(text: &str, date_1904: bool) -> Meant {
    read_as(text, date_1904, Reads::Any)
}

fn read_as(text: &str, date_1904: bool, reads: Reads) -> Meant {
    let plain = plain_digits(text);
    let text = plain.as_deref().unwrap_or(text).trim();
    let number = |text: &str| text.parse::<f64>().ok().filter(|n| n.is_finite());
    if let Some(n) = number(text) {
        return Meant::Number(n);
    }
    if let Some(n) = text.strip_suffix('%').and_then(|t| number(t.trim_end())) {
        return Meant::Number(n / 100.);
    }
    read_moment(text, date_1904, reads)
}

pub(super) fn value_moment(text: &str, date_1904: bool) -> Meant {
    let digits = plain_digits(text);
    read_moment(
        digits.as_deref().unwrap_or(text).trim_matches(' '),
        date_1904,
        Reads::Any,
    )
}

fn read_moment(text: &str, date_1904: bool, reads: Reads) -> Meant {
    match moment(text, date_1904, reads) {
        Said::Moment(at) => Meant::Number(at.day.unwrap_or(0) as f64 + at.time.unwrap_or(0.)),
        Said::Text => Meant::Text,
        Said::Unsure => Meant::Unsure,
    }
}

fn month_of(word: &str) -> Option<u32> {
    let word = word.strip_suffix('.').unwrap_or(word);
    let is = |month: &&str| *month == word || month[..3] == *word;
    Some(MONTHS.iter().position(is)? as u32 + 1)
}

/// How a month was named.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MonthName {
    Short,
    Full,
    /// As it is shown in Arabic.
    Arabic,
    /// Another Arabic name, as in the Levant.
    OtherArabic,
}

/// The month with this name in small letters.
pub(crate) fn month_named(name: &str) -> Option<(u32, MonthName)> {
    let word = name.strip_suffix('.').unwrap_or(name);
    if let Some(month) = month_of(name) {
        let is_short = word.len() == 3;
        return Some((
            month,
            if is_short {
                MonthName::Short
            } else {
                MonthName::Full
            },
        ));
    }
    if word == "sept" {
        return Some((9, MonthName::Short));
    }
    let names: [&[&str]; 12] = [
        &["يناير", "كانون الثاني"],
        &["فبراير", "شباط"],
        &["مارس", "آذار"],
        &["أبريل", "إبريل", "ابريل", "نيسان"],
        &["مايو", "أيار"],
        &["يونيو", "يونيه", "حزيران"],
        &["يوليو", "يوليه", "تموز"],
        &["أغسطس", "اغسطس", "آب"],
        &["سبتمبر", "أيلول"],
        &["أكتوبر", "اكتوبر", "تشرين الأول", "تشرين الاول"],
        &["نوفمبر", "تشرين الثاني"],
        &["ديسمبر", "كانون الأول", "كانون الاول"],
    ];
    let month = names.iter().position(|names| names.contains(&name))?;
    let is_shown = !name.contains("ون ") && !name.contains("ين ") && !LEVANT.contains(&name);
    let kind = if is_shown {
        MonthName::Arabic
    } else {
        MonthName::OtherArabic
    };
    Some((month as u32 + 1, kind))
}

const LEVANT: [&str; 8] = [
    "شباط",
    "آذار",
    "نيسان",
    "أيار",
    "حزيران",
    "تموز",
    "آب",
    "أيلول",
];

/// Whether a word is the name of a month, also one that is not read here.
fn is_month(word: &str) -> bool {
    month_of(word).is_some() || word == "sept" || ARABIC_MONTHS.contains(&word)
}

/// The words between digits and the signs that dates, times and amounts have.
fn names(text: &str) -> impl Iterator<Item = &str> {
    let other = |c: char| c.is_ascii_digit() || " -/.,:%$€£¥()+'".contains(c);
    text.split(other).filter(|word| !word.is_empty())
}

/// Before or after noon. A letter beside a number is a code otherwise, such as `P1`.
fn is_half(word: &str) -> bool {
    matches!(word, "am" | "pm" | "a" | "p" | "ص" | "م")
}

/// The words of a text, without the half of the day behind a time or an hour.
fn without_half(text: &str) -> Vec<&str> {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if let [.., time, half] = words[..] {
        let is_hour = time.len() <= 2 && time.bytes().all(|b| b.is_ascii_digit());
        if is_half(half) && (is_hour || time.contains(':')) {
            words.pop();
        }
    }
    words
}

/// Whether a text has only what dates, times and amounts are made of.
fn may_be_number(text: &str) -> bool {
    text.contains(|c: char| c.is_ascii_digit())
        && without_half(text).iter().all(|word| {
            let is_time = word.contains(':');
            names(word).all(|name| is_month(name) || (is_time && is_half(name)))
        })
}

/// Whether a month is named in a text that is known here, in any order with the day.
pub(crate) fn names_month(text: &str) -> bool {
    names(&text.to_lowercase()).any(is_month)
}

/// The numbers in a text that can be a date with the name of a month, which is not known here
/// or does not say everything, such as `januar 2016`, `1-janv-26`, `2026年1月5日` or `may 5`:
/// from small to large, each of them once. Without the time of day.
pub(super) fn date_numbers(text: &str) -> Option<Vec<u32>> {
    let plain = plain_digits(text);
    let text = plain.as_deref().unwrap_or(text).to_lowercase();
    let has_digit = text.contains(|c: char| c.is_ascii_digit());
    let has_name = names(&text).any(is_month) || !may_be_number(&text);
    if !has_digit || !text.contains(char::is_alphabetic) || !has_name {
        return None;
    }
    let mut words = without_half(&text);
    if words.len() < text.split_whitespace().count() {
        // The hour.
        words.pop();
    }
    let mut numbers = Vec::new();
    for word in words.iter().filter(|word| !word.contains(':')) {
        for digits in word.split(|c: char| !c.is_ascii_digit()) {
            match digits.len() {
                0 => {}
                1..=4 => numbers.push(digits.parse().ok()?),
                _ => return None,
            }
        }
    }
    numbers.sort_unstable();
    numbers.dedup();
    (1..=3).contains(&numbers.len()).then_some(numbers)
}

/// Whether these numbers, from [`date_numbers`], can be the date that `n` is.
pub(super) fn can_be_date(numbers: &[u32], n: f64, date_1904: bool) -> bool {
    let Ok(day) = to_day(n, date_1904) else {
        return false;
    };
    let (y, m, d) = parts(day);
    let y = y as u32;
    if let [one] = *numbers {
        // Beside a month it is the day of some year, or the year, which is the first day.
        let is_day = one == d || (one == y % 100 && d == 1);
        return (one == y && d == 1) || (day >= DAY_1930 && is_day);
    }
    // Two digits are a year from 1930 on.
    (numbers.contains(&y) || day >= DAY_1930)
        && numbers.iter().all(|part| [y, y % 100, m, d].contains(part))
}

/// All that [`date_numbers`] can give for the date that `n` is.
pub(super) fn numbers_of_date(n: f64, date_1904: bool) -> Vec<Vec<u32>> {
    let Ok(day) = to_day(n, date_1904) else {
        return Vec::new();
    };
    let (y, m, d) = parts(day);
    let all = [y as u32, y as u32 % 100, m, d];
    let mut found: Vec<Vec<u32>> = (1..16_u32)
        .map(|chosen| {
            let mut some: Vec<u32> = (0..4)
                .filter(|i| (chosen >> i) & 1 == 1)
                .map(|i| all[i])
                .collect();
            some.sort_unstable();
            some.dedup();
            some
        })
        .filter(|numbers| can_be_date(numbers, n, date_1904))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The first and the last number that [`can_be_date`] can be true for.
pub(super) fn date_bounds(numbers: &[u32], date_1904: bool) -> (f64, f64) {
    let first = if date_1904 { DAY_1904 } else { 0 };
    let year = numbers.iter().find(|n| (1900..=9999).contains(*n));
    let (from, to) = match year {
        Some(&y) => (day_of(y as i32, 1, 1), day_of(y as i32, 12, 31)),
        None => (Some(DAY_1930), None),
    };
    let to = to.unwrap_or(LAST_DAY) - first + 1;
    ((from.unwrap_or(0) - first) as f64, to as f64)
}

/// Read a date, a time, or both. Days and months in digits are only read after the year,
/// as in 2026-12-31: which one comes first depends on the country.
fn moment(text: &str, date_1904: bool, reads: Reads) -> Said {
    let text = text.to_lowercase();
    match whole_moment(&text, date_1904, reads) {
        // The numbers beside the month say which dates it can be. See `date_numbers`.
        Said::Unsure if reads == Reads::Any && names(&text).any(is_month) => Said::Text,
        said => said,
    }
}

fn whole_moment(text: &str, date_1904: bool, reads: Reads) -> Said {
    if !may_be_number(text) {
        // A month may have a name that is not known here. See `date_numbers`.
        let has_digit = text.contains(|c: char| c.is_ascii_digit());
        return if reads == Reads::Date && has_digit {
            Said::Unsure
        } else {
            Said::Text
        };
    }
    let mut words: Vec<&str> = text.split_whitespace().collect();
    let half = match words.last() {
        Some(&"am" | &"pm") => words.pop(),
        _ => None,
    };
    let time = match words.last() {
        Some(word) if word.contains(':') || half.is_some() => {
            let Some(time) = time_of(word, half, words.len() > 1) else {
                return Said::Unsure;
            };
            words.pop();
            Some(time)
        }
        _ => None,
    };
    if words.is_empty() {
        return Said::Moment(Moment { day: None, time });
    }
    match date_of(&words, date_1904) {
        Said::Moment(Moment { day, .. }) => Said::Moment(Moment { day, time }),
        Said::Text if time.is_some() => Said::Unsure,
        said => said,
    }
}

fn time_of(word: &str, half: Option<&str>, has_date: bool) -> Option<f64> {
    let parts: Vec<&str> = word.split(':').collect();
    if parts.len() > 3 || (parts.len() == 1 && half.is_none()) {
        return None;
    }
    let whole = |text: &str| {
        let fits = (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
        fits.then(|| text.parse::<u32>().ok()).flatten()
    };
    let mut hours = whole(parts[0])?;
    let minutes = parts.get(1).map_or(Some(0), |text| whole(text))?;
    let seconds: f64 = match parts.get(2) {
        Some(text) => {
            let (before, after) = text.split_once('.').unwrap_or((text, "0"));
            whole(before)?;
            if after.len() > 3 || !after.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            text.parse().ok()?
        }
        None => 0.,
    };
    if minutes > 59 || seconds >= 60. || (has_date && hours > 23) {
        return None;
    }
    if let Some(half) = half {
        if !(1..=12).contains(&hours) {
            return None;
        }
        hours = hours % 12 + if half == "pm" { 12 } else { 0 };
    }
    Some((f64::from(hours * 3600 + minutes * 60) + seconds) / 86_400.)
}

fn date_of(words: &[&str], date_1904: bool) -> Said {
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let number = |text: &str, longest: usize| {
        (is_digits(text) && text.len() <= longest)
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    let year = |text: &str| number(text, 4).filter(|_| text.len() == 4);
    let found = |y: u32, m: u32, d: u32| {
        let first = if date_1904 { DAY_1904 } else { 0 };
        match day_of(y as i32, m, d) {
            Some(day) if day >= first => Said::Moment(Moment {
                day: Some(day - first),
                time: None,
            }),
            // Before the first year, or a day that no month has.
            _ => Said::Text,
        }
    };
    if let [word] = words {
        let parts: Vec<&str> = word.split(['-', '/']).collect();
        let mixed = word.contains('-') && word.contains('/');
        // A telephone or part number.
        let is_other = |part: &&str| part.len() > 4 || part.len() == 3;
        if parts.len() > 1 && parts.iter().all(|p| is_digits(p)) && parts.iter().any(is_other) {
            return Said::Text;
        }
        return match parts.as_slice() {
            _ if mixed => Said::Unsure,
            [y, m, d] if year(y).is_some() => match (year(y), number(m, 2), number(d, 2)) {
                (Some(y), Some(m), Some(d)) => found(y, m, d),
                _ => Said::Unsure,
            },
            [d, m, y] => match (number(d, 2), number(m, 2), month_of(m), year(y)) {
                (Some(d), _, Some(m), Some(y)) => found(y, m, d),
                (Some(d), Some(m), _, Some(y)) if d == m => found(y, m, d),
                _ => Said::Unsure,
            },
            _ => Said::Unsure,
        };
    }
    match words {
        [d, m, y] if month_of(m).is_some() => match (number(d, 2), month_of(m), year(y)) {
            (Some(d), Some(m), Some(y)) => found(y, m, d),
            _ => Said::Unsure,
        },
        [m, d, y] => {
            let d = d.strip_suffix(',').and_then(|d| number(d, 2));
            match (month_of(m), d, year(y)) {
                (Some(m), Some(d), Some(y)) => found(y, m, d),
                _ => Said::Unsure,
            }
        }
        _ => Said::Unsure,
    }
}

/// Year, month and day.
fn parts(day: i64) -> (i32, u32, u32) {
    match day {
        // What Excel shows for a blank cell.
        0 => (1900, 1, 0),
        60 => (1900, 2, 29),
        _ => hijri::excel_serial_to_gregorian(day as f64, false)
            .map_or((1900, 1, 0), |date| (date.year(), date.month(), date.day())),
    }
}

fn day_of(year: i32, month: u32, day: u32) -> Option<i64> {
    if (year, month, day) == (1900, 2, 29) {
        return Some(60);
    }
    if !(1900..=9999).contains(&year) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    Some(hijri::gregorian_to_excel_serial(date, false) as i64)
}

fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn month_length(year: i32, month: u32) -> u32 {
    match month {
        2 if is_leap(year) || year == 1900 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0 for Monday to 6 for Sunday.
fn weekday(day: i64) -> usize {
    (day - 2).rem_euclid(7) as usize
}

/// The month so many months later, and the last day it has.
fn months_later((year, month, _): (i32, u32, u32), months: i64) -> Attempt<(i32, u32, u32)> {
    let index = i64::from(year) * 12 + i64::from(month) - 1 + months;
    let (year, month) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
    if !(1900..=9999).contains(&year) {
        return Err(CellError::Num);
    }
    let year = year as i32;
    Ok((year, month, month_length(year, month)))
}

/// Days with 30 in each month, as `YEARFRAC` counts them in the United States.
fn days_360_us(from: (i32, u32, u32), to: (i32, u32, u32)) -> i64 {
    let ends_february = |(y, m, d): (i32, u32, u32)| m == 2 && d == month_length(y, 2);
    let (mut d1, mut d2) = (from.2, to.2);
    if d1 >= 30 && d2 == 31 {
        d2 = 30;
    }
    if d1 == 31 {
        d1 = 30;
    }
    if ends_february(from) {
        d1 = 30;
        if ends_february(to) {
            d2 = 30;
        }
    }
    days_360((from.0, from.1, d1), (to.0, to.1, d2))
}

fn days_360_europe(from: (i32, u32, u32), to: (i32, u32, u32)) -> i64 {
    days_360((from.0, from.1, from.2.min(30)), (to.0, to.1, to.2.min(30)))
}

fn days_360(from: (i32, u32, u32), to: (i32, u32, u32)) -> i64 {
    i64::from(to.0 - from.0) * 360
        + (i64::from(to.1) - i64::from(from.1)) * 30
        + (i64::from(to.2) - i64::from(from.2))
}

/// The length of the year that `YEARFRAC` with basis 1 divides by. Worked out from many
/// results of Excel by David A. Wheeler: <https://dwheeler.com/yearfrac/excel-ooxml-yearfrac.pdf>.
fn mean_year(from: (i32, u32, u32), to: (i32, u32, u32)) -> f64 {
    let within_a_year = from.0 == to.0 || (from.0 + 1 == to.0 && (from.1, from.2) >= (to.1, to.2));
    if !within_a_year {
        let years = i64::from(to.0 - from.0) + 1;
        let leaps = (from.0..=to.0).filter(|year| is_leap(*year)).count();
        return 365. + leaps as f64 / years as f64;
    }
    let has_leap_day = |year: i32| is_leap(year) && from < (year, 3, 1) && to >= (year, 3, 1);
    let is_long = (from.0 == to.0 && is_leap(from.0))
        || has_leap_day(from.0)
        || has_leap_day(to.0)
        || (to.1, to.2) == (2, 29);
    if is_long {
        366.
    } else {
        365.
    }
}

/// The days off in a week from Monday, by the number that Excel has for them.
fn weekend(number: f64) -> Option<[bool; 7]> {
    let number = number as i64;
    let mut off = [false; 7];
    match number {
        1..=7 => {
            let first = (number as usize + 4) % 7;
            off[first] = true;
            off[(first + 1) % 7] = true;
        }
        11..=17 => off[(number as usize - 5) % 7] = true,
        _ => return None,
    }
    Some(off)
}

/// The number of days of work from one day to another, both included.
fn working_days(from: i64, to: i64, off: &[bool; 7], holidays: &BTreeSet<i64>) -> i64 {
    let days = to - from + 1;
    let in_week = off.iter().filter(|off| !**off).count() as i64;
    let rest = (from + days / 7 * 7..=to).filter(|day| !off[weekday(*day)]);
    let free = holidays.range(from..=to).filter(|day| !off[weekday(**day)]);
    days / 7 * in_week + rest.count() as i64 - free.count() as i64
}

impl EvalCtx<'_, '_> {
    pub(super) fn date_function(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        name: &str,
        args: &[Expr],
    ) -> CellValue {
        let (least, most) = match name {
            "YEAR" | "MONTH" | "DAY" | "HOUR" | "MINUTE" | "SECOND" | "ISOWEEKNUM"
            | "DATEVALUE" | "TIMEVALUE" => (1, 1),
            "WEEKDAY" | "WEEKNUM" => (1, 2),
            "DAYS" | "EDATE" | "EOMONTH" => (2, 2),
            "TIME" | "DATEDIF" => (3, 3),
            "NETWORKDAYS.INTL" | "WORKDAY.INTL" => (2, 4),
            _ => (2, 3),
        };
        if args.len() < least || args.len() > most {
            return CellValue::Error(CellError::Value);
        }
        let result = match name {
            "YEAR" | "MONTH" | "DAY" => self.day(wb, at, &args[0]).map(|day| {
                let (y, m, d) = parts(day);
                match name {
                    "YEAR" => f64::from(y),
                    "MONTH" => f64::from(m),
                    _ => f64::from(d),
                }
            }),
            "DAYS" => self.days(wb, at, args),
            "HOUR" | "MINUTE" | "SECOND" => self.time_part(wb, at, name, &args[0]),
            "TIME" => self.time(wb, at, args),
            "DATEVALUE" | "TIMEVALUE" => self.said(wb, at, name == "DATEVALUE", &args[0]),
            "WEEKDAY" => self.weekday_number(wb, at, args),
            "WEEKNUM" => self.week_number(wb, at, args),
            "ISOWEEKNUM" => self
                .day(wb, at, &args[0])
                .and_then(|day| self.iso_week(day)),
            "EDATE" | "EOMONTH" => self.month_later(wb, at, name == "EOMONTH", args),
            "DATEDIF" => self.date_dif(wb, at, args),
            "DAYS360" => self.days_360(wb, at, args),
            "YEARFRAC" => self.year_part(wb, at, args),
            _ => self.work(wb, at, name, args),
        };
        result.map_or_else(CellValue::Error, CellValue::Number)
    }

    /// A number, or the number that a text says.
    fn date_number(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<f64> {
        let value = self.value(wb, at, arg)?;
        self.as_date_number(wb, &value)
    }

    fn as_date_number(&mut self, wb: &Workbook, value: &CellValue) -> Attempt<f64> {
        if !matches!(value, CellValue::Text(_) | CellValue::RichText(_)) {
            self.unsupported |= unknown(value);
            return self.coerce_number(wb, value);
        }
        match read_as(&value.to_plain_string(), wb.date_1904, Reads::Date) {
            Meant::Number(n) => Ok(n),
            Meant::Text => Err(CellError::Value),
            Meant::Unsure => {
                self.unsupported = true;
                Err(CellError::Value)
            }
        }
    }

    /// A number of a function that came with an add-in once, and takes no TRUE.
    fn strict_number(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<f64> {
        let value = self.value(wb, at, arg)?;
        self.unsupported |= matches!(value, CellValue::Bool(_));
        self.as_date_number(wb, &value)
    }

    /// The day of an argument, counted from 1900.
    fn day(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<i64> {
        let number = self.date_number(wb, at, arg)?;
        to_day(number, wb.date_1904)
    }

    fn strict_day(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<i64> {
        let number = self.strict_number(wb, at, arg)?;
        to_day(number, wb.date_1904)
    }

    fn days(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let to = self.day(wb, at, &args[0])?;
        Ok((to - self.day(wb, at, &args[1])?) as f64)
    }

    fn time_part(&mut self, wb: &Workbook, at: CellCoord, name: &str, arg: &Expr) -> Attempt<f64> {
        let number = self.date_number(wb, at, arg)?;
        to_day(number, wb.date_1904)?;
        // To the nearest second, as a cell shows the time.
        let seconds = (number.fract() * 86_400.).round() as u32 % 86_400;
        Ok(f64::from(match name {
            "HOUR" => seconds / 3600,
            "MINUTE" => seconds / 60 % 60,
            _ => seconds % 60,
        }))
    }

    fn time(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let mut seconds = 0.;
        for (arg, unit) in args.iter().zip([3600., 60., 1.]) {
            let number = self.date_number(wb, at, arg)?.trunc();
            if number.abs() > 32_767. {
                return Err(CellError::Num);
            }
            seconds += number * unit;
        }
        if seconds < 0. {
            return Err(CellError::Num);
        }
        Ok(seconds % 86_400. / 86_400.)
    }

    /// `DATEVALUE` and `TIMEVALUE`, which only read text.
    fn said(&mut self, wb: &Workbook, at: CellCoord, day: bool, arg: &Expr) -> Attempt<f64> {
        let value = self.value(wb, at, arg)?;
        if !matches!(value, CellValue::Text(_) | CellValue::RichText(_)) {
            return Err(CellError::Value);
        }
        let text = value.to_plain_string();
        let text = plain_digits(&text).unwrap_or(text);
        match moment(text.trim(), wb.date_1904, Reads::Date) {
            Said::Moment(at) if day => Ok(at.day.unwrap_or(0) as f64),
            Said::Moment(at) => Ok(at.time.unwrap_or(0.).fract()),
            Said::Text => Err(CellError::Value),
            Said::Unsure => {
                self.unsupported = true;
                Err(CellError::Value)
            }
        }
    }

    fn weekday_number(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let day = weekday(self.day(wb, at, &args[0])?);
        let kind = match args.get(1) {
            Some(arg) => self.date_number(wb, at, arg)?.trunc(),
            None => 1.,
        };
        let from = |first: usize| ((day + 7 - first) % 7) as f64;
        match kind as i64 {
            1 => Ok(from(6) + 1.),
            2 => Ok(from(0) + 1.),
            3 => Ok(from(0)),
            kind @ 11..=17 => Ok(from(kind as usize - 11) + 1.),
            _ => Err(CellError::Num),
        }
    }

    fn week_number(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let day = self.strict_day(wb, at, &args[0])?;
        let kind = match args.get(1) {
            Some(arg) => self.strict_number(wb, at, arg)?.trunc(),
            None => 1.,
        };
        let first = match kind as i64 {
            1 => 6,
            2 => 0,
            kind @ 11..=17 => kind - 11,
            21 => return self.iso_week(day),
            _ => return Err(CellError::Num),
        };
        // The week with 1 January is the first one.
        let new_year = day_of(parts(day).0, 1, 1).ok_or(CellError::Num)?;
        let before = (weekday(new_year) as i64 + 7 - first) % 7;
        self.unsupported |= day == 0;
        Ok(((day - new_year + before).div_euclid(7) + 1) as f64)
    }

    /// The week of a day, where the first week is the one with the first Thursday.
    fn iso_week(&mut self, day: i64) -> Attempt<f64> {
        let thursday = day - weekday(day) as i64 + 3;
        if !(1..=LAST_DAY).contains(&thursday) {
            self.unsupported = true;
            return Err(CellError::Num);
        }
        let new_year = day_of(parts(thursday).0, 1, 1).ok_or(CellError::Num)?;
        Ok(((thursday - new_year) / 7 + 1) as f64)
    }

    fn month_later(
        &mut self,
        wb: &Workbook,
        at: CellCoord,
        last: bool,
        args: &[Expr],
    ) -> Attempt<f64> {
        let day = self.strict_day(wb, at, &args[0])?;
        let months = self.strict_number(wb, at, &args[1])?.trunc();
        if months.abs() > 120_000. {
            return Err(CellError::Num);
        }
        let from = parts(day);
        let (year, month, length) = months_later(from, months as i64)?;
        let to = if last { length } else { from.2.min(length) };
        // There is no month before the first one that a blank cell could be in.
        self.unsupported |= to == 0;
        from_day(day_of(year, month, to.max(1)), wb.date_1904)
    }

    fn date_dif(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let from_day = self.day(wb, at, &args[0])?;
        let to_day = self.day(wb, at, &args[1])?;
        let unit = self.value(wb, at, &args[2])?.to_plain_string();
        if from_day > to_day {
            return Err(CellError::Num);
        }
        let (from, to) = (parts(from_day), parts(to_day));
        let months = i64::from(to.0 - from.0) * 12 + i64::from(to.1)
            - i64::from(from.1)
            - i64::from(to.2 < from.2);
        let days = match unit.to_ascii_lowercase().as_str() {
            "d" => to_day - from_day,
            "m" => months,
            "y" => months / 12,
            "ym" => months % 12,
            "md" if to.2 >= from.2 => i64::from(to.2) - i64::from(from.2),
            "md" => {
                // Excel adds the length of the month before, even if that is too little.
                let (_, _, length) = months_later(to, -1)?;
                i64::from(to.2) + i64::from(length) - i64::from(from.2)
            }
            "yd" => {
                let later = i32::from((to.1, to.2) < (from.1, from.2));
                let between = |first: i32| {
                    let start = day_of(first, from.1, from.2.max(1))?;
                    Some(day_of(first + later, to.1, to.2.max(1))? - start)
                };
                let (one, two) = (between(from.0), between(to.0 - later));
                // Which of the years counts for 29 February is not documented.
                self.unsupported |= one != two;
                two.or(one).ok_or(CellError::Num)?
            }
            _ => return Err(CellError::Num),
        };
        Ok(days as f64)
    }

    fn days_360(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let from = parts(self.day(wb, at, &args[0])?);
        let to = parts(self.day(wb, at, &args[1])?);
        let europe = match args.get(2) {
            Some(arg) => coerce_bool(&self.value(wb, at, arg)?)?,
            None => false,
        };
        if europe {
            return Ok(days_360_europe(from, to) as f64);
        }
        let ends = |(y, m, d): (i32, u32, u32)| d == month_length(y, m);
        let start = if ends(from) { 30 } else { from.2 };
        // For a month that ends before the 31st, and for days that go back, the
        // documentation is not what is known of Excel.
        self.unsupported |= (ends(to) && to.2 < 31 && (to.1 == 2 || start < 30))
            || (from > to && (ends(from) || ends(to)));
        let end = match to.2 {
            31 if start >= 30 => 30,
            // The first day of the next month.
            day => day,
        };
        Ok(days_360((from.0, from.1, start), (to.0, to.1, end)) as f64)
    }

    fn year_part(&mut self, wb: &Workbook, at: CellCoord, args: &[Expr]) -> Attempt<f64> {
        let one = self.strict_day(wb, at, &args[0])?;
        let two = self.strict_day(wb, at, &args[1])?;
        let basis = match args.get(2) {
            Some(arg) => self.strict_number(wb, at, arg)?.trunc(),
            None => 0.,
        };
        let (first, last) = (one.min(two), one.max(two));
        let (from, to) = (parts(first), parts(last));
        // Nobody wrote down what the day that never was does here.
        self.unsupported |= first <= 60 && last > 0 && first != last;
        let days = (last - first) as f64;
        match basis as i64 {
            _ if !(0. ..=4.).contains(&basis) => Err(CellError::Num),
            0 => Ok(days_360_us(from, to) as f64 / 360.),
            1 if first == last => Ok(0.),
            1 => Ok(days / mean_year(from, to)),
            2 => Ok(days / 360.),
            3 => Ok(days / 365.),
            _ => Ok(days_360_europe(from, to) as f64 / 360.),
        }
    }

    /// `NETWORKDAYS`, `WORKDAY` and those with a weekend of their own.
    fn work(&mut self, wb: &Workbook, at: CellCoord, name: &str, args: &[Expr]) -> Attempt<f64> {
        let has_weekend = name.ends_with(".INTL");
        let counts = name.starts_with("NETWORKDAYS");
        let from = self.strict_day(wb, at, &args[0])?;
        let second = if counts {
            self.strict_day(wb, at, &args[1])?
        } else {
            let days = self.strict_number(wb, at, &args[1])?.trunc();
            if days.abs() > LAST_DAY as f64 {
                return Err(CellError::Num);
            }
            days as i64
        };
        let off = match args.get(2) {
            Some(arg) if has_weekend && *arg != Expr::Missing => self.days_off(wb, at, arg)?,
            _ => [false, false, false, false, false, true, true],
        };
        let holidays = match args.get(if has_weekend { 3 } else { 2 }) {
            Some(arg) => self.holidays(wb, at, arg)?,
            None => BTreeSet::new(),
        };
        if off == [true; 7] {
            return if counts {
                Ok(0.)
            } else {
                Err(CellError::Value)
            };
        }
        if counts {
            let (first, last) = (from.min(second), from.max(second));
            if let Some(error) = self.charge_work(holidays.len() as u64 + 8) {
                return Err(error);
            }
            let days = working_days(first, last, &off, &holidays);
            return Ok(if from > second { -days } else { days } as f64);
        }
        let (step, mut left, mut day) = (second.signum(), second.abs(), from);
        while left > 0 {
            if let Some(error) = self.charge_work(4) {
                return Err(error);
            }
            day += step;
            if !(0..=LAST_DAY).contains(&day) {
                return Err(CellError::Num);
            }
            left -= i64::from(!off[weekday(day)] && !holidays.contains(&day));
        }
        from_day(Some(day), wb.date_1904)
    }

    /// A weekend as a number, or as a text with a 1 for each day off from Monday.
    fn days_off(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<[bool; 7]> {
        let value = self.value(wb, at, arg)?;
        match &value {
            CellValue::Text(_) | CellValue::RichText(_) => {
                let text = value.to_plain_string();
                if text.len() != 7 || !text.bytes().all(|b| b == b'0' || b == b'1') {
                    return Err(CellError::Value);
                }
                let mut off = [false; 7];
                for (off, digit) in off.iter_mut().zip(text.bytes()) {
                    *off = digit == b'1';
                }
                Ok(off)
            }
            value => {
                self.unsupported |= !matches!(value, CellValue::Number(_));
                weekend(self.coerce_number(wb, value)?.trunc()).ok_or(CellError::Num)
            }
        }
    }

    fn holidays(&mut self, wb: &Workbook, at: CellCoord, arg: &Expr) -> Attempt<BTreeSet<i64>> {
        let values = self.collect_arg_values(wb, at.0, at.1, at.2, arg, false);
        let mut days = BTreeSet::new();
        for value in values.iter().filter(|value| !value.is_empty()) {
            self.unsupported |= matches!(value, CellValue::Bool(_));
            days.insert(to_day(self.as_date_number(wb, value)?, wb.date_1904)?);
        }
        Ok(days)
    }
}

fn to_day(number: f64, date_1904: bool) -> Attempt<i64> {
    let first = if date_1904 { DAY_1904 } else { 0 };
    let last = LAST_DAY - first;
    if !(number >= 0. && number < (last + 1) as f64) {
        return Err(CellError::Num);
    }
    Ok(number.floor() as i64 + first)
}

fn from_day(day: Option<i64>, date_1904: bool) -> Attempt<f64> {
    let first = if date_1904 { DAY_1904 } else { 0 };
    match day {
        Some(day) if (first..=LAST_DAY).contains(&day) => Ok((day - first) as f64),
        _ => Err(CellError::Num),
    }
}
