// SPDX-License-Identifier: MPL-2.0
//! What people type as a value of a rule. A number or a date that is not understood must not
//! become a text, because every number would then be smaller than it.
use super::spec::NUMBER_LIKE_MESSAGE;
use super::xml::refuse;
use crate::edit::parse_literal_input;
use crate::formula::names_month;
use crate::model::{CellValue, Workbook};
use crate::Result;

/// The text with the digits and signs of a formula. Marks for the direction are left out.
pub(crate) fn plain(text: &str) -> String {
    let sign = |c: char| {
        Some(match c {
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
            '٫' => '.',
            '٬' => ',',
            '٪' => '%',
            '\u{2212}' => '-',
            '\u{a0}' | '\u{202f}' => ' ',
            '\u{200e}'
            | '\u{200f}'
            | '\u{61c}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => return None,
            c => c,
        })
    };
    let plain: String = text.chars().filter_map(sign).collect();
    plain.trim().to_owned()
}

/// The number without the commas between its thousands. `None` if they are somewhere else.
fn without_commas(text: &str) -> Option<String> {
    if !text.contains(',') {
        return Some(text.to_owned());
    }
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let mut groups = whole.trim_start_matches(['+', '-']).split(',');
    let is_digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let first = groups.next()?;
    let is_right = (1..=3).contains(&first.len())
        && !first.starts_with('0')
        && is_digits(first)
        && is_digits(part)
        && groups.all(|group| group.len() == 3 && is_digits(group));
    is_right.then(|| text.replace(',', ""))
}

pub(crate) fn read_number(plain: &str) -> Option<f64> {
    match parse_literal_input(&without_commas(plain)?) {
        CellValue::Number(n) => Some(n),
        _ => None,
    }
}

/// A number that somebody types, with commas between the thousands or not, in the digits of
/// either language.
pub fn typed_number(text: &str) -> Option<f64> {
    read_number(&plain(text))
}

/// A date with the year first, and the time if there is one.
fn read_date(plain: &str, date_1904: bool) -> Option<f64> {
    let (date, time) = match plain.split_once([' ', 'T']) {
        Some((date, time)) => (date, Some(time.trim())),
        None => (plain, None),
    };
    let date = date.replace('/', "-");
    let mut parts = date.split('-');
    let is_part = |part: Option<&str>, most: usize| {
        part.is_some_and(|part| {
            (1..=most).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
        })
    };
    let has_year = date.find('-') == Some(4) && is_part(parts.next(), 4);
    if !(has_year && is_part(parts.next(), 2) && is_part(parts.next(), 2) && parts.next().is_none())
    {
        return None;
    }
    let text = time.map_or_else(|| date.clone(), |time| format!("{date} {time}"));
    let serial = crate::hijri::parse_iso_datetime_to_serial(&text, date_1904);
    serial.filter(|serial| *serial >= 0.)
}

/// Whether Excel may take a text for a number, a date or a time.
fn may_be_number(plain: &str) -> bool {
    let has_digit = plain.contains(|c: char| c.is_ascii_digit());
    if !has_digit {
        return false;
    }
    if plain.parse::<f64>().is_ok_and(f64::is_infinite) {
        return true;
    }
    let lower = plain.to_lowercase();
    let half = ["am", "pm", "ص", "م"].into_iter();
    let time = half.filter_map(|half| lower.strip_suffix(half)).next();
    let is_sign =
        |c: char| c.is_ascii_digit() || c.is_whitespace() || "+-.,/:%()،$€£¥₺₹₪₩﷼".contains(c);
    if time.unwrap_or(&lower).chars().all(is_sign) {
        return true;
    }
    // A date with the name of the month.
    let mut words = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty());
    let mut has_month = false;
    let is_date = words.all(|word| {
        let is_month = names_month(word);
        has_month |= is_month;
        is_month || word.bytes().all(|b| b.is_ascii_digit())
    });
    is_date && has_month
}

/// What a value is that somebody types for a rule. It is read as in a cell, and a part of a
/// hundred and a date count as numbers too.
pub(super) fn typed(wb: &Workbook, text: &str) -> Result<CellValue> {
    let plain = plain(text);
    if let Some(share) = plain
        .strip_suffix('%')
        .and_then(|n| read_number(n.trim_end()))
    {
        return Ok(CellValue::Number(share / 100.));
    }
    if let Some(n) = read_number(&plain).or_else(|| read_date(&plain, wb.date_1904)) {
        return Ok(CellValue::Number(n));
    }
    let value = parse_literal_input(&plain);
    if !matches!(value, CellValue::Text(_)) {
        return Ok(value);
    }
    // A number that starts with a zero, or has more digits than a number can hold, is a text
    // in a cell as well.
    let is_name = plain.bytes().all(|b| b.is_ascii_digit());
    if !is_name && may_be_number(&plain) {
        return Err(refuse(NUMBER_LIKE_MESSAGE));
    }
    Ok(CellValue::text(text))
}

/// A number of the file as a date, if it is one and can be read back as the same number.
pub(super) fn date_text(wb: &Workbook, n: f64) -> Option<String> {
    let (year, month, day) = crate::hijri::excel_serial_to_date_parts(n.floor(), wb.date_1904)?;
    let mut text = format!("{year:04}-{month:02}-{day:02}");
    if n.fract() != 0. {
        let seconds = (n.fract() * 86_400.).round() as u32;
        let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        text.push_str(&format!(" {hour:02}:{minute:02}"));
        if second != 0 {
            text.push_str(&format!(":{second:02}"));
        }
    }
    (read_date(&text, wb.date_1904) == Some(n)).then_some(text)
}
