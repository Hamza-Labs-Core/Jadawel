// SPDX-License-Identifier: MPL-2.0
//! The value behind what a cell of another app shows, such as `$1,240.00` or
//! `12/25/2026`, for a cell whose number format is known.
//!
//! A value is taken only if the format shows it exactly like that. Anything else is for
//! the caller to keep as text: a wrong number is worse than none.

use chrono::NaiveDate;

use crate::clipboard::ClipContent;
use crate::hijri::gregorian_to_excel_serial;
use crate::model::CellValue;
use crate::numfmt::{date_pattern, format_value, is_hijri};

/// What people see is short. This keeps a long text from costing time.
const MAX_CHARS: usize = 300;
const DAY: f64 = 86_400.0;

/// The value that `code` shows as `shown`. `built_in` is the number of the format:
/// 14 and 22 look different in every country, so they do not say what comes first.
pub(crate) fn through_format(shown: &str, code: &str, built_in: u32) -> Option<ClipContent> {
    if shown.chars().count() > MAX_CHARS {
        return None;
    }
    let shown = tidy(shown);
    if matches!(built_in, 14 | 22) {
        return short_date(&shown, built_in == 22);
    }
    match date_pattern(code) {
        Some((pattern, elapsed)) => date_or_time(&shown, code, &pattern, elapsed),
        None => number(&shown, code).map(|n| ClipContent::Value(CellValue::Number(n))),
    }
}

/// Whether a number without a format is shown like this.
pub(crate) fn looks_like(n: f64, shown: &str) -> bool {
    let shown = tidy(shown);
    shown.parse() == Ok(n) || format(n, "General") == shown
}

/// Whether the day `serial`, which counts from 1900, is the one that `shown` shows.
/// `None` if nothing in there tells which day it is. Only the numbers of the year, the
/// month and the day are compared: names and their order are different in every country.
pub(crate) fn shows_date(serial: f64, shown: &str, code: &str) -> Option<bool> {
    let shown = tidy(shown);
    let mut there: Vec<(usize, u32)> = digit_runs(&shown)
        .into_iter()
        .filter_map(|run| Some((run.len(), run.parse().ok()?)))
        .collect();
    let units = units(&date_pattern(code)?.0)?;
    let has = |wanted: char, longest: usize| {
        let mut all = units.iter().enumerate();
        all.any(|(i, &(unit, count))| {
            unit == wanted && count <= longest && !(unit == 'm' && is_minute(&units, i))
        })
    };
    let (year, month, day) = (has('y', 4), has('m', 2), has('d', 2));
    if there.is_empty() || !(year || month || day) {
        return None;
    }
    if is_hijri(code) {
        if !year {
            return None;
        }
        // Calendars differ by a day or two, which may be another year.
        let own = crate::hijri::excel_serial_to_hijri(serial, false)?.year as u32;
        return Some(there.iter().any(|&(len, n)| {
            let own = if len > 2 { own } else { own % 100 };
            n.abs_diff(own) <= 1
        }));
    }
    let Some((y, m, d)) = crate::hijri::excel_serial_to_date_parts(serial, false) else {
        return Some(false);
    };
    let y = y as u32;
    let mut take = |found: &dyn Fn(usize, u32) -> bool| {
        let at = there.iter().position(|&(len, n)| found(len, n));
        at.map(|at| there.swap_remove(at)).is_some()
    };
    Some(
        (!year || take(&|len, n| if len > 2 { n == y } else { n == y % 100 }))
            && (!month || take(&|_, n| n == m))
            && (!day || take(&|_, n| n == d)),
    )
}

/// Western digits and signs, plain spaces and no direction marks.
fn tidy(shown: &str) -> String {
    let plain = shown.chars().filter_map(|ch| {
        Some(match ch {
            '\u{660}'..='\u{669}' => (b'0' + (ch as u32 - 0x660) as u8) as char,
            '\u{6F0}'..='\u{6F9}' => (b'0' + (ch as u32 - 0x6F0) as u8) as char,
            '\u{66B}' => '.',
            '\u{66C}' => ',',
            '\u{66A}' => '%',
            '\u{2212}' => '-',
            '\u{200E}' | '\u{200F}' | '\u{61C}' => return None,
            _ if ch.is_whitespace() => ' ',
            _ => ch,
        })
    });
    plain.collect::<String>().trim().to_owned()
}

/// Spaces that only align the numbers of a column may be missing.
fn same(a: &str, b: &str) -> bool {
    let letters = |s: &str| s.chars().filter(|c| *c != ' ').collect::<String>();
    letters(a) == letters(b)
}

fn format(value: f64, code: &str) -> String {
    tidy(&format_value(&CellValue::Number(value), Some(code), false).text)
}

/// The one value among `candidates` that is shown like this.
fn only(candidates: impl IntoIterator<Item = f64>, fits: impl Fn(f64) -> bool) -> Option<f64> {
    let mut found = None;
    for value in candidates {
        if found == Some(value) || !value.is_finite() || !fits(value) {
            continue;
        }
        if found.replace(value).is_some() {
            return None;
        }
    }
    found
}

// ---- Numbers ----

fn number(shown: &str, code: &str) -> Option<f64> {
    let part = if code.contains('%') { 100.0 } else { 1.0 };
    let swapped = |text: &str| -> String {
        text.chars()
            .map(|c| match c {
                '.' => ',',
                ',' => '.',
                _ => c,
            })
            .collect()
    };
    let with_signs = |n: f64| [n / part, -n / part];
    let runs = runs(shown);
    let read = |text: &str| text.replace(',', "").parse::<f64>().ok();
    let point: Vec<f64> = runs
        .iter()
        .filter_map(|run| read(run))
        .chain(fraction(shown))
        .flat_map(with_signs)
        .collect();
    // Half of the world writes 1.240,50.
    let comma: Vec<f64> = runs
        .iter()
        .filter_map(|run| read(&swapped(run)))
        .flat_map(with_signs)
        .collect();
    let a = only(point, |n| same(&format(n, code), shown));
    let b = only(comma, |n| same(&swapped(&format(n, code)), shown));
    match (a, b) {
        (Some(a), Some(b)) if a != b => None,
        _ => a.or(b),
    }
}

/// Every part of the text that is written like a number.
fn runs(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() && found.len() < 16 {
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || matches!(bytes[i], b'.' | b',')) {
            i += 1;
        }
        if !bytes[start..i].iter().any(u8::is_ascii_digit) {
            i = i.max(start + 1);
            continue;
        }
        if matches!(bytes.get(i), Some(b'E' | b'e')) {
            let sign = usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
            let digits = bytes[i + 1 + sign..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            i += if digits > 0 { 1 + sign + digits } else { 0 };
        }
        found.push(text[start..i].trim_matches([',', '.']));
    }
    found
}

/// `1/2` and `3 1/2`.
fn fraction(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(['-', '(']).trim_end_matches(')');
    let (above, below) = text.split_once('/')?;
    let (whole, above) = above.trim().rsplit_once(' ').unwrap_or(("0", above.trim()));
    let read = |text: &str| -> Option<f64> {
        let text = text.trim();
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
    };
    let below = read(below).filter(|n| *n > 0.0)?;
    Some(read(whole)? + read(above)? / below)
}

// ---- Dates and times ----

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Year,
    Month,
    /// A name, which has no digits.
    MonthName,
    Day,
    Hour,
    Minute,
    Second,
    Noon,
}

/// The letters of a format for dates and times in their order, and how often each is
/// repeated. `a` stands for `AM/PM`.
fn units(pattern: &str) -> Option<Vec<(char, usize)>> {
    let mut runs: Vec<(char, usize)> = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch.to_ascii_lowercase() {
            '"' => while chars.next().is_some_and(|c| c != '"') {},
            '\\' | '_' | '*' => {
                chars.next();
            }
            'a' => {
                let rest: String = chars.clone().take(4).collect();
                let rest = rest.to_ascii_lowercase();
                let len = [("m/pm", 4), ("/p", 2)]
                    .into_iter()
                    .find(|(word, _)| rest.starts_with(word))?
                    .1;
                chars.nth(len - 1);
                runs.push(('a', 1));
            }
            unit @ ('y' | 'm' | 'd' | 'h' | 's') => {
                let mut count = 1;
                while chars.next_if(|c| c.to_ascii_lowercase() == unit).is_some() {
                    count += 1;
                }
                runs.push((unit, count));
            }
            _ => {}
        }
    }
    Some(runs)
}

/// `m` next to hours or seconds stands for minutes.
fn is_minute(units: &[(char, usize)], i: usize) -> bool {
    let is = |i: Option<usize>, unit| i.and_then(|i| units.get(i)).is_some_and(|u| u.0 == unit);
    is(i.checked_sub(1), 'h') || is(Some(i + 1), 's')
}

/// The parts of a date or time in the order of its format. `None` for years of two
/// digits, which do not say what century they are in.
fn parts(pattern: &str) -> Option<Vec<Part>> {
    let runs = units(pattern)?;
    let mut parts = Vec::new();
    for (i, &(unit, count)) in runs.iter().enumerate() {
        parts.push(match unit {
            'y' if count < 3 => return None,
            'y' => Part::Year,
            'm' if is_minute(&runs, i) => Part::Minute,
            'm' if count > 2 => Part::MonthName,
            'm' => Part::Month,
            // The day of the week follows from the date.
            'd' if count > 2 => continue,
            'd' => Part::Day,
            'h' => Part::Hour,
            's' => Part::Second,
            _ => Part::Noon,
        });
    }
    Some(parts)
}

fn digit_runs(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .collect()
}

fn date_or_time(shown: &str, code: &str, pattern: &str, elapsed: bool) -> Option<ClipContent> {
    if is_hijri(code) {
        return None;
    }
    let parts = parts(pattern)?;
    let has = |part: Part| parts.contains(&part);
    let written: Vec<Part> = parts
        .iter()
        .copied()
        .filter(|part| !matches!(part, Part::MonthName | Part::Noon))
        .collect();
    let digits = digit_runs(shown);
    if digits.len() != written.len() {
        return None;
    }
    let read = |part: Part| -> Option<u32> {
        let mut found = None;
        for (_, digits) in written.iter().zip(&digits).filter(|(p, _)| **p == part) {
            let n = digits.parse().ok()?;
            if found.replace(n).is_some_and(|old| old != n) {
                return None;
            }
        }
        found
    };
    let or_zero = |part: Part| if has(part) { read(part) } else { Some(0) };
    let (hour, minute, second) = (
        or_zero(Part::Hour)?,
        or_zero(Part::Minute)?,
        or_zero(Part::Second)?,
    );
    if minute > 59 || second > 59 || (hour > 23 && !elapsed) || hour > 1_000_000 {
        return None;
    }
    let seconds = f64::from(hour) * 3600.0 + f64::from(minute * 60 + second);
    let named = has(Part::MonthName);
    let dated = has(Part::Year) || has(Part::Month) || has(Part::Day) || named;
    let days = if dated {
        let (year, day) = (read(Part::Year)?, read(Part::Day)?);
        let months = if named {
            1..=12
        } else {
            read(Part::Month).map(|m| m..=m)?
        };
        let date = |month| NaiveDate::from_ymd_opt(year.try_into().ok()?, month, day);
        let from = |date| gregorian_to_excel_serial(date, false);
        months.filter_map(date).map(from).collect()
    } else if has(Part::Hour) {
        vec![0.0]
    } else {
        return None;
    };
    let noon: &[f64] = if has(Part::Noon) {
        &[0.0, DAY / 2.0, -DAY / 2.0]
    } else {
        &[0.0]
    };
    let candidates = days
        .iter()
        .flat_map(|day| noon.iter().map(move |half| (day, (half + seconds) / DAY)))
        .filter(|(_, time)| elapsed || (0.0..1.0).contains(time))
        .map(|(day, time)| day + time);
    let value = only(candidates, |n| n >= 0.0 && same(&format(n, code), shown))?;
    if !dated {
        return Some(ClipContent::Value(CellValue::Number(value)));
    }
    date_content(value, has(Part::Hour) || has(Part::Minute))
}

/// The date in a way that does not depend on where the days of the workbook start.
pub(crate) fn date_content(value: f64, timed: bool) -> Option<ClipContent> {
    let (year, month, day) = crate::hijri::excel_serial_to_date_parts(value, false)?;
    let mut text = format!("{year:04}-{month:02}-{day:02}");
    if timed {
        let seconds = (value.fract() * DAY).round() as u32;
        let (hour, minute) = (seconds / 3600, seconds / 60 % 60);
        text += &format!("T{hour:02}:{minute:02}:{:02}", seconds % 60);
    }
    Some(ClipContent::Date(text))
}

/// A date in the order of some country, if there is only one way to read it.
fn short_date(shown: &str, timed: bool) -> Option<ClipContent> {
    let (date, time) = shown.split_once(' ').unwrap_or((shown, ""));
    if !timed && !time.is_empty() {
        return None;
    }
    let sign = date.chars().find(|c| !c.is_ascii_digit())?;
    if !matches!(sign, '/' | '-' | '.') {
        return None;
    }
    let fields: Vec<&str> = date.split(sign).collect();
    let [a, b, c] = fields[..] else { return None };
    let short = |text: &str| matches!(text.len(), 1 | 2);
    let read = |text: &str| -> Option<u32> {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())?
    };
    let (year, month, day) = if a.len() == 4 && short(b) && short(c) {
        (read(a)?, read(b)?, read(c)?)
    } else if c.len() == 4 && short(a) && short(b) {
        let (a, b) = (read(a)?, read(b)?);
        match (a, b) {
            _ if a == b || (a > 12 && b <= 12) => (read(c)?, b, a),
            _ if b > 12 && a <= 12 => (read(c)?, a, b),
            // The fifth of December or the twelfth of May.
            _ => return None,
        }
    } else {
        return None;
    };
    // A year such as 1447 is a Hijri one.
    let date =
        NaiveDate::from_ymd_opt(year.try_into().ok()?, month, day).filter(|_| year >= 1900)?;
    let mut value = gregorian_to_excel_serial(date, false);
    if !time.is_empty() {
        let code = match (
            digit_runs(time).len(),
            time.ends_with(|c: char| c.is_ascii_digit()),
        ) {
            (2, true) => "h:mm",
            (3, true) => "h:mm:ss",
            (2, false) => "h:mm AM/PM",
            (3, false) => "h:mm:ss AM/PM",
            _ => return None,
        };
        // 09:05 is the same time as 9:05.
        let time = time
            .strip_prefix('0')
            .filter(|t| !t.starts_with(':'))
            .unwrap_or(time);
        let ClipContent::Value(CellValue::Number(time)) = date_or_time(time, code, code, false)?
        else {
            return None;
        };
        value += time;
    }
    date_content(value, !time.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(shown: &str, code: &str) -> Option<String> {
        let id = match code {
            "Short Date" => 14,
            "General Date" => 22,
            _ => 0,
        };
        Some(match through_format(shown, code, id)? {
            ClipContent::Value(CellValue::Number(n)) => format!("{n}"),
            ClipContent::Date(text) => text,
            other => format!("{other:?}"),
        })
    }

    #[test]
    fn a_value_is_read_only_if_its_format_shows_it_so() {
        for (shown, code, value) in [
            ("$1,240.00", "\"$\"#,##0.00", "1240"),
            ("(300)", "0_);(0)", "-300"),
            ("(300) ", "#,##0_);[Red]\\(#,##0\\)", "-300"),
            ("12.5%", "0.0%", "0.125"),
            ("-12%", "0%", "-0.12"),
            ("1.50E+05", "0.00E+00", "150000"),
            ("1.5E-3", "0.0E+0", "0.0015"),
            ("5 of 10", "0\" of 10\"", "5"),
            ("1,500", "0.000", "1.5"),
            ("1.500", "0.000", "1.5"),
            ("1.240,50 €", "#,##0.00\\ \"€\"", "1240.5"),
            ("١٬٢٤٠٫٥٠", "#,##0.00", "1240.5"),
            ("1/2", "# ?/?", "0.5"),
            ("3 1/2", "# ?/?", "3.5"),
            ("12:30", "h:mm", "0.5208333333333334"),
            ("25:30", "[h]:mm", "1.0625"),
            ("6:00 PM", "h:mm AM/PM", "0.75"),
            ("12:15 AM", "h:mm AM/PM", "0.010416666666666666"),
            ("25/12/2026", "dd\\/mm\\/yyyy", "2026-12-25"),
            ("12/25/2026", "m/d/yyyy", "2026-12-25"),
            ("5-Dec-2026", "d\\-mmm\\-yyyy", "2026-12-05"),
            (
                "Saturday, December 5, 2026",
                "dddd, mmmm d, yyyy",
                "2026-12-05",
            ),
            (
                "2026-12-05 14:30",
                "yyyy-mm-dd hh:mm",
                "2026-12-05T14:30:00",
            ),
            ("25/12/2026", "Short Date", "2026-12-25"),
            ("12/25/2026", "Short Date", "2026-12-25"),
            ("5.5.2026", "Short Date", "2026-05-05"),
            ("2026-12-05", "Short Date", "2026-12-05"),
            ("25/12/2026 14:05", "General Date", "2026-12-25T14:05:00"),
            (
                "12/25/2026 2:05:09 PM",
                "General Date",
                "2026-12-25T14:05:09",
            ),
        ] {
            assert_eq!(read(shown, code).as_deref(), Some(value), "{shown} {code}");
        }
        for (shown, code) in [
            ("1.5", "0.000"),
            ("5 of 11", "0\" of 10\""),
            ("12.30", "h:mm"),
            ("1K", "0,\"K\""),
            ("12:61", "h:mm"),
            ("01/09/47", "dd/mm/yy"),
            ("05/12/26", "Short Date"),
            ("05/12/2026", "Short Date"),
            ("01/09/1447", "Short Date"),
            ("31/13/2026", "Short Date"),
            ("25/12/2026 14:05", "Short Date"),
            ("01/09/1447", "B2dd/mm/yyyy"),
            ("5-Dec", "d-mmm"),
            ("n/a", "0.00"),
            ("1234567890123456789", "0"),
            ("30/02/2026", "dd/mm/yyyy"),
        ] {
            assert_eq!(read(shown, code), None, "{shown} {code}");
        }
    }
}
