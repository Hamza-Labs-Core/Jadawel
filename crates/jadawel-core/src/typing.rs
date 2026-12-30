// SPDX-License-Identifier: MPL-2.0
//! Numbers, dates and times as people type them in a cell: with commas between the
//! thousands, in Arabic digits, and with the day and the month in the order of the
//! computer's region. Whatever is not certain stays the text that it is.
use std::borrow::Cow;

use crate::edit::parse_literal_input;
use crate::error::{JadawelError, Result};
use crate::formula::{month_named, MonthName};
use crate::hijri::{excel_serial_to_date_parts, parse_iso_datetime_to_serial};
use crate::model::{CellValue, Workbook};
use crate::numfmt::{date_pattern, is_calendar_date, is_percent};
use crate::rules::typed::{has_thousands, plain, read_number, read_share};

/// Years of two digits belong to the time from 1930 to 2029.
const FIRST_SHORT_YEAR: u32 = 30;
pub(crate) const SECONDS_OF_DAY: u32 = 86_400;

/// Which part of a date comes first where it is written in digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOrder {
    DayFirst,
    MonthFirst,
    YearFirst,
}

/// How the region of a computer writes dates in digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateStyle {
    pub order: DateOrder,
    pub separator: char,
    /// A year of two digits is one of our calendar.
    pub has_short_years: bool,
}

impl DateStyle {
    /// Read a pattern such as `dd/MM/yyyy`. `None` if it does not have a day, a month and a
    /// year.
    pub fn from_pattern(pattern: &str) -> Option<Self> {
        let mut parts = Vec::new();
        let mut separator = None;
        let mut is_quoted = false;
        for c in pattern.chars() {
            match c {
                '\'' => is_quoted = !is_quoted,
                _ if is_quoted => {}
                'd' | 'M' | 'y' => {
                    if parts.last() != Some(&c) {
                        parts.push(c);
                    }
                }
                '/' | '-' | '.' if separator.is_none() && parts.len() == 1 => separator = Some(c),
                _ => {}
            }
        }
        let order = match parts[..] {
            ['d', 'M', 'y'] => DateOrder::DayFirst,
            ['M', 'd', 'y'] => DateOrder::MonthFirst,
            ['y', 'M', 'd'] => DateOrder::YearFirst,
            _ => return None,
        };
        Some(Self {
            order,
            separator: separator.unwrap_or('/'),
            has_short_years: true,
        })
    }

    fn write(self, (year, month, day): (i32, u32, u32)) -> String {
        let s = self.separator;
        match self.order {
            DateOrder::DayFirst => format!("{day:02}{s}{month:02}{s}{year:04}"),
            DateOrder::MonthFirst => format!("{month:02}{s}{day:02}{s}{year:04}"),
            DateOrder::YearFirst => format!("{year:04}{s}{month:02}{s}{day:02}"),
        }
    }
}

/// The signs in a number that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signs {
    /// Before the parts of one.
    pub decimal: char,
    /// Between the thousands.
    pub thousands: char,
}

impl Default for Signs {
    /// Those of a file: `1,234.5`.
    fn default() -> Self {
        Self {
            decimal: '.',
            thousands: ',',
        }
    }
}

impl Signs {
    /// A number without a format, written with the standard signs.
    pub(crate) fn of_plain(self, text: String) -> String {
        match self.decimal {
            '.' => text,
            decimal => text.replace('.', decimal.encode_utf8(&mut [0; 4])),
        }
    }
}

/// What the computer says about numbers and dates that are typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Region {
    /// `None` if it is not known. Then only dates that are the same everywhere are read.
    pub dates: Option<DateStyle>,
    /// `1,5` is one and a half there, so a comma does not stand between thousands. `None` if
    /// it is not known. Then `1,500` is not certain.
    pub has_decimal_comma: Option<bool>,
    /// What stands between the thousands, if it is known.
    pub thousands: Option<char>,
}

impl Region {
    /// Semicolon CSV uses a decimal comma even on a point-decimal computer.
    pub(crate) fn for_decimal_csv(self) -> Self {
        Self {
            has_decimal_comma: Some(true),
            ..self
        }
    }

    /// The signs of the numbers that are shown.
    pub fn signs(self) -> Signs {
        let Some(is_comma) = self.has_decimal_comma else {
            return Signs::default();
        };
        let (decimal, usual) = if is_comma { (',', '.') } else { ('.', ',') };
        // The Arabic ones go with Arabic digits.
        let thousands = self.thousands.filter(|c| *c != decimal && *c != '٬');
        // Few fonts have the narrow space.
        let thousands = thousands.map(|c| if c.is_whitespace() { '\u{a0}' } else { c });
        Signs {
            decimal,
            thousands: thousands.unwrap_or(usual),
        }
    }

    /// A formula of the file as it is typed here.
    pub(crate) fn formula(self, formula: Cow<'_, str>) -> Cow<'_, str> {
        if self.has_decimal_comma != Some(true) {
            return formula;
        }
        Cow::Owned(crate::formula::signs::with_comma(&formula).into_owned())
    }

    /// A formula that is typed here as the file has it.
    pub(crate) fn typed_formula(self, formula: &str) -> Result<Cow<'_, str>> {
        if self.has_decimal_comma != Some(true) {
            return Ok(formula.into());
        }
        crate::formula::signs::from_comma(formula)
            .ok_or_else(|| JadawelError::MalformedContent(COMMA_MESSAGE.into()))
    }

    /// What people type between the thousands. There are two of some signs.
    fn typed_thousands(self) -> char {
        match self.signs().thousands {
            space if space.is_whitespace() => ' ',
            '’' => '\'',
            sign => sign,
        }
    }

    /// What is typed, with the digits and signs of this region instead of the Arabic ones.
    pub(crate) fn plain(self, raw: &str) -> String {
        match self.has_decimal_comma {
            Some(true) => {
                let thousands = self.typed_thousands();
                let raw = raw.replace('٫', ",");
                plain(&raw.replace('٬', thousands.encode_utf8(&mut [0; 4])))
            }
            _ => plain(raw),
        }
    }

    /// A number that another program shows, with the standard signs. `None` if it has signs
    /// that mean something else here.
    pub(crate) fn shown_number(self, text: &str) -> Option<Cow<'_, str>> {
        let Some(is_comma) = self.has_decimal_comma else {
            return Some(text.into());
        };
        let plain = self.plain(text);
        let inner = plain.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
        let standard = self.standard(inner.unwrap_or(&plain))?.into_owned();
        // `1.500 €` is not read as one and a half.
        let is_same = standard == inner.unwrap_or(&plain);
        if is_comma && is_same && standard.contains(['.', ',']) {
            return None;
        }
        Some(match (is_same, inner) {
            (true, _) => text.into(),
            (_, Some(_)) => format!("({standard})").into(),
            _ => standard.into(),
        })
    }

    /// A number that is typed here, with the standard signs. Everything else stays as it is.
    /// `None` for what looks like a number and is none here, such as `1.5` for one and a
    /// half.
    pub(crate) fn standard(self, plain: &str) -> Option<Cow<'_, str>> {
        let Some(is_comma) = self.has_decimal_comma else {
            return Some(plain.into());
        };
        // `1.234`, `1 234` or `1’234`, as the region has it. The other ones stay a text.
        let own = self.typed_thousands();
        let plain_sign = |c: char| if own == '\'' && c == '’' { own } else { c };
        if !is_comma && (own == ',' || !plain.chars().any(|c| plain_sign(c) == own)) {
            return Some(plain.into());
        }
        let number = plain.strip_suffix('%').map_or(plain, str::trim_end);
        let is_number = number.contains(|c: char| c.is_ascii_digit())
            && number
                .chars()
                .all(|c| c.is_ascii_digit() || c == own || " +-.,'’eE".contains(c));
        if !is_number || !number.contains(['.', ',', ' ', '\'', '’']) {
            return Some(plain.into());
        }
        let share = &plain[number.len()..];
        let (mantissa, exponent) = match number.find(['e', 'E']) {
            Some(at) => number.split_at(at),
            None => (number, ""),
        };
        let mantissa: String = mantissa.chars().map(plain_sign).collect();
        let (whole, part) = match mantissa.split_once(self.signs().decimal) {
            Some((whole, part)) => (whole, Some(part)),
            None => (&*mantissa, None),
        };
        let unsigned = whole.trim_start_matches(['+', '-']);
        let is_digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
        let sign = unsigned.contains(own).then_some(own);
        let mut groups = unsigned.split(|c| Some(c) == sign);
        let first = groups.next()?;
        let is_right = is_digits(first)
            && part.is_none_or(|part| is_digits(part) && !part.is_empty())
            && whole.len() - unsigned.len() <= 1
            && (sign.is_none()
                || (1..=3).contains(&first.len())
                    && !first.starts_with('0')
                    && groups.all(|group| group.len() == 3 && is_digits(group)));
        if !is_right {
            return (!is_comma).then(|| plain.into());
        }
        let whole = match sign {
            Some(sign) => whole.replace(sign, ","),
            None => whole.to_owned(),
        };
        let part = part.map(|part| format!(".{part}")).unwrap_or_default();
        Some(format!("{whole}{part}{exponent}{share}").into())
    }
}

/// For `=1.5` where a comma stands before the parts of one.
pub const COMMA_MESSAGE: &str =
    "Write decimals with a comma and put ; between arguments, for example =ROUND(1,25;1).";

/// A value, and the format that a cell without one gets for it.
#[derive(Debug, PartialEq)]
struct Read {
    number: f64,
    format: String,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Number,
    /// A part of a hundred.
    Share,
    /// With a time or without one.
    Day,
    Time,
}

/// What is typed in a cell with the style `style_id`, and the format that the cell gets.
pub(crate) fn typed(wb: &Workbook, style_id: usize, raw: &str) -> (CellValue, Option<String>) {
    let code = wb.format_code_for(style_id).unwrap_or("General");
    if code == "@" {
        // A cell for text keeps what is typed, such as 007.
        return (CellValue::text(raw), None);
    }
    let typed = wb.region.plain(raw);
    // What the file could have for it. Without that it is a date or a text.
    let standard = wb.region.standard(&typed);
    let literal: &str = match &standard {
        Some(number) if **number != typed => number.as_ref(),
        Some(_) => raw,
        None => "",
    };
    let in_cell = |n: f64| match is_percent(code) && n.abs() >= 1. {
        // As in Excel, 10 and 0.1 are both 10% there.
        true => read_share(standard.as_deref().unwrap_or_default()).unwrap_or(n / 100.),
        false => n,
    };
    let value = match parse_literal_input(literal) {
        CellValue::Number(n) => return (CellValue::Number(in_cell(n)), None),
        CellValue::Text(_) => CellValue::text(raw),
        value => return (value, None),
    };
    let Some(read) = read(raw, wb.region, wb.date_1904) else {
        return (value, None);
    };
    let is_general = code.eq_ignore_ascii_case("General");
    let is_moment = date_pattern(code).is_some();
    // A date in a cell for times would be shown as 0:00, and a time in one for dates as a day
    // in 1900.
    let needs_format = match read.kind {
        Kind::Number => is_general,
        Kind::Share => is_general || is_moment,
        Kind::Day => !shows_days(code),
        Kind::Time => !is_moment || shows_days(code),
    };
    let number = match read.kind {
        Kind::Number => in_cell(read.number),
        _ => read.number,
    };
    if read.kind == Kind::Time && number >= 1. && !needs_format {
        let format = (wb.style(style_id).format_source == crate::model::FormatSource::TypedClock)
            .then(|| longer_than_a_day(code, number))
            .flatten()
            .map(Into::into);
        return (CellValue::Number(number), format);
    }
    let format = (needs_format && !read.format.is_empty()).then_some(read.format);
    (CellValue::Number(number), format)
}

fn read(raw: &str, region: Region, date_1904: bool) -> Option<Read> {
    let plain = region.plain(raw);
    let standard = region.standard(&plain);
    let plain = plain.as_str();
    let is = |kind: Kind, number: f64, format: String| Read {
        number,
        format,
        kind,
    };
    if !plain.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let is_comma = region.has_decimal_comma == Some(true);
    let number = standard.as_deref().unwrap_or_default();
    let share = number.strip_suffix('%').map(str::trim_end);
    let digits = share.unwrap_or(number);
    if !digits.is_empty() && (is_comma || has_thousands(raw, region)) {
        let has_part = digits.contains('.');
        if share.is_some() {
            if let Some(n) = read_share(digits) {
                let format = if has_part { "0.00%" } else { "0%" };
                return Some(is(Kind::Share, n, format.into()));
            }
        } else if let Some(n) = read_number(digits) {
            let format = match (digits.contains(','), has_part) {
                (true, false) => "#,##0",
                (true, true) => "#,##0.00",
                _ => "",
            };
            return Some(is(Kind::Number, n, format.into()));
        }
    }
    if let Some((n, format)) = read_date(plain, region.dates, date_1904) {
        return Some(is(Kind::Day, n, format));
    }
    if let Some((seconds, format)) = read_time(plain) {
        return Some(is(Kind::Time, part_of_day(seconds), format.into()));
    }
    plain.match_indices([' ', 'T']).find_map(|(at, _)| {
        let (day, format) = read_date(&plain[..at], region.dates, date_1904)?;
        let (seconds, time) = read_time(plain[at + 1..].trim_start())?;
        let is_time = seconds < SECONDS_OF_DAY;
        let format = format!("{format} {time}");
        is_time.then(|| is(Kind::Day, day + part_of_day(seconds), format))
    })
}

/// The format for `30:00` in a cell that has the format `code` for a time of the day, where it
/// would look like 6:00. `None` if the cell counts hours or minutes already.
pub(crate) fn longer_than_a_day(code: &str, number: f64) -> Option<&'static str> {
    // `[h]` and `[mm]`, but not `[Magenta]`.
    let counts = |inside: &str| {
        let is = |unit: char| inside.chars().all(|c| c.eq_ignore_ascii_case(&unit));
        !inside.is_empty() && ['h', 'm', 's'].into_iter().any(is)
    };
    let mut brackets = code.split('[').skip(1);
    if brackets.any(|part| {
        part.split_once(']')
            .is_some_and(|(inside, _)| counts(inside))
    }) {
        return None;
    }
    let (pattern, _) = date_pattern(code)?;
    let seconds = (number * f64::from(SECONDS_OF_DAY)).round() as u32 % 60;
    let has_seconds = pattern.contains(['s', 'S']) || seconds != 0;
    Some(if has_seconds { "[h]:mm:ss" } else { "[h]:mm" })
}

/// Infer elapsed hours only when every numeric input of a direct SUM is a time.
/// Scan stored cells within the evaluator's budget, including for whole columns.
pub(crate) fn sum_format(
    wb: &Workbook,
    at: crate::formula::CellCoord,
    expr: &crate::formula::Expr,
    mut budget: usize,
) -> Option<&'static str> {
    use crate::formula::Expr;
    use crate::model::FormatSource;
    let Expr::Call { name, args } = expr else {
        return None;
    };
    if !name.eq_ignore_ascii_case("SUM") {
        return None;
    }
    let cell = wb.sheets.get(at.0)?.get_cell(at.1, at.2)?;
    let CellValue::Number(total) = cell.value else {
        return None;
    };
    if total < 1. {
        return None;
    }
    let id = cell.style_id;
    let code = wb.format_code_for(id).unwrap_or("General");
    let mut seconds = match wb.style(id).format_source {
        FormatSource::ChosenGeneral => return None,
        _ if code.eq_ignore_ascii_case("General") => false,
        FormatSource::TypedClock if !shows_days(code) => {
            longer_than_a_day(code, total)? == "[h]:mm:ss"
        }
        _ => return None,
    };
    let mut last_time_style = None;
    for arg in args {
        let (sheet, r1, c1, r2, c2) = match *arg {
            Expr::CellRef {
                ref sheet,
                row,
                col,
            } => (sheet, row, col, row, col),
            Expr::RangeRef {
                ref sheet,
                start_row,
                start_col,
                end_row,
                end_col,
            } => (
                sheet,
                start_row.min(end_row),
                start_col.min(end_col),
                start_row.max(end_row),
                start_col.max(end_col),
            ),
            _ => return None,
        };
        let index = match sheet {
            Some(name) => wb.sheet_index_by_name(name)?,
            None => at.0,
        };
        for (&(_, col), cell) in wb.sheets.get(index)?.cells.scan_range((r1, c1)..=(r2, c2)) {
            budget = budget.checked_sub(1)?;
            if !(c1..=c2).contains(&col) || !matches!(cell.value, CellValue::Number(_)) {
                continue;
            }
            if last_time_style == Some(cell.style_id) {
                continue;
            }
            let code = wb.format_code_for(cell.style_id)?;
            let (pattern, _) = date_pattern(code)?;
            if shows_days(code) {
                return None;
            }
            last_time_style = Some(cell.style_id);
            seconds |= pattern.contains(['s', 'S']);
        }
    }
    last_time_style?;
    Some(
        if seconds || (total * f64::from(SECONDS_OF_DAY)).round() % 60. != 0. {
            "[h]:mm:ss"
        } else {
            "[h]:mm"
        },
    )
}

/// Whether a format shows something of a date, if only its month.
fn shows_days(code: &str) -> bool {
    is_calendar_date(code)
        || date_pattern(code).is_some_and(|(pattern, is_elapsed)| {
            !is_elapsed && !pattern.contains(['h', 'H', 's', 'S'])
        })
}

pub(crate) fn part_of_day(seconds: u32) -> f64 {
    f64::from(seconds) / f64::from(SECONDS_OF_DAY)
}

/// The digits of a part of a date or a time.
fn digits(text: &str, most: usize) -> Option<u32> {
    let is_right = (1..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    is_right.then(|| text.parse().ok()).flatten()
}

/// A time such as `8:30`, `20:30:15` or `8:30 pm`, in seconds, and its format.
pub(crate) fn read_time(text: &str) -> Option<(u32, &'static str)> {
    let lower = text.to_lowercase();
    let half = |ends: &[&str]| {
        let mut ends = ends.iter();
        ends.find_map(|end| lower.strip_suffix(end).map(str::trim_end))
    };
    let (time, is_late) = match (half(&["am", "ص"]), half(&["pm", "م"])) {
        (Some(time), _) => (time, Some(false)),
        (_, Some(time)) => (time, Some(true)),
        _ => (lower.as_str(), None),
    };
    let parts: Vec<&str> = time.split(':').collect();
    let two = |text: &str| digits(text, 2).filter(|n| text.len() == 2 && *n < 60);
    let (hour, minute, second) = match parts[..] {
        // Without a colon, `5 م` is five meters.
        [hour] if lower.ends_with(['m']) && is_late.is_some() => (hour, 0, None),
        [hour, minute] => (hour, two(minute)?, None),
        [hour, minute, second] => (hour, two(minute)?, Some(two(second)?)),
        _ => return None,
    };
    let hour = digits(hour, 4)?;
    let hour = match is_late {
        Some(is_late) if (1..=12).contains(&hour) => hour % 12 + if is_late { 12 } else { 0 },
        Some(_) => return None,
        None => hour,
    };
    let format = match (is_late.is_some(), hour >= 24, second.is_some()) {
        (true, _, false) => "h:mm AM/PM",
        (true, _, true) => "h:mm:ss AM/PM",
        // Hours that were worked, and not a time of the day.
        (_, true, _) => "[h]:mm:ss",
        (_, _, false) => "h:mm",
        (_, _, true) => "h:mm:ss",
    };
    Some((hour * 3600 + minute * 60 + second.unwrap_or(0), format))
}

/// A date, and a format that shows it as it was typed.
fn read_date(text: &str, style: Option<DateStyle>, date_1904: bool) -> Option<(f64, String)> {
    let ((year, month, day), format) = numeric_date(text, style).or_else(|| {
        // With the name of a month.
        named_date(text)
    })?;
    if !(1900..=9999).contains(&year) {
        return None;
    }
    let iso = format!("{year:04}-{month:02}-{day:02}");
    let serial = parse_iso_datetime_to_serial(&iso, date_1904)?;
    (serial >= 0.).then_some((serial, format))
}

type DateParts = (u32, u32, u32);

fn numeric_date(text: &str, style: Option<DateStyle>) -> Option<(DateParts, String)> {
    let separator = text.chars().find(|c| !c.is_ascii_digit())?;
    let is_known = style.is_some_and(|style| style.separator == separator);
    if !(matches!(separator, '/' | '-') || is_known) {
        return None;
    }
    let parts: Vec<&str> = text.split(separator).collect();
    let [first, second, third] = parts[..] else {
        return None;
    };
    let s = separator;
    if first.len() == 4 {
        let date = (digits(first, 4)?, digits(second, 2)?, digits(third, 2)?);
        return Some((date, format!("yyyy{s}mm{s}dd")));
    }
    let style = style?;
    let year = |text: &str| year(text, style.has_short_years);
    let (first, second) = (first, digits(second, 2)?);
    Some(match style.order {
        DateOrder::DayFirst => (
            (year(third)?, second, digits(first, 2)?),
            format!("dd{s}mm{s}yyyy"),
        ),
        DateOrder::MonthFirst => (
            (year(third)?, digits(first, 2)?, second),
            format!("mm{s}dd{s}yyyy"),
        ),
        DateOrder::YearFirst => (
            (year(first)?, second, digits(third, 2)?),
            format!("yyyy{s}mm{s}dd"),
        ),
    })
}

fn year(text: &str, is_short_known: bool) -> Option<u32> {
    match text.len() {
        4 => digits(text, 4),
        2 if is_short_known => {
            let year = digits(text, 2)?;
            Some(year + if year < FIRST_SHORT_YEAR { 2000 } else { 1900 })
        }
        _ => None,
    }
}

/// A date such as `31 Dec 2025`, `December 31, 2025`, `31-Dec-25`, `31 ديسمبر 2025` or
/// `Dec 2025`.
fn named_date(text: &str) -> Option<(DateParts, String)> {
    let is_dashed = text.contains('-');
    let lower = text.to_lowercase();
    // Months with a name of two words.
    let mut lower = lower.replace("كانون ال", "كانون_ال");
    lower = lower.replace("تشرين ال", "تشرين_ال");
    let words: Vec<&str> = lower
        .split([' ', '-', '/', ',', '،'])
        .filter(|word| !word.is_empty())
        .collect();
    let (day, name, year_text, is_day_first) = match words[..] {
        [name, year] => (None, name, year, true),
        [day, name, year] if day.as_bytes()[0].is_ascii_digit() => (Some(day), name, year, true),
        [name, day, year] => (Some(day), name, year, false),
        _ => return None,
    };
    let (month, name) = month_named(&name.replace('_', " "))?;
    let year = year(year_text, is_dashed && day.is_some())?;
    let format = match (name, day.is_some(), is_day_first) {
        (MonthName::Short, false, _) => "mmm yyyy",
        (MonthName::Full, false, _) => "mmmm yyyy",
        (MonthName::Short, _, true) if is_dashed => "d-mmm-yyyy",
        (MonthName::Short, _, true) => "d mmm yyyy",
        (MonthName::Short, _, false) => "mmm d, yyyy",
        (MonthName::Full, _, true) => "d mmmm yyyy",
        (MonthName::Full, _, false) => "mmmm d, yyyy",
        (MonthName::Arabic, false, _) => "[$-C01]mmmm yyyy",
        (MonthName::Arabic, ..) => "[$-C01]d mmmm yyyy",
        // It would be shown under another name.
        (MonthName::OtherArabic, false, _) => "mm/yyyy",
        (MonthName::OtherArabic, ..) => "dd/mm/yyyy",
    };
    let day = day.map_or(Some(1), |day| digits(day, 2))?;
    Some(((year, month, day), format.into()))
}

/// `0.0512` as `5.12%`. The digits are moved, so that nothing is rounded.
fn share_text(n: f64) -> String {
    let text = n.abs().to_string();
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let part = format!("{part:0<2}");
    let (hundredths, rest) = part.split_at(2);
    let whole = format!("{whole}{hundredths}");
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        whole => whole,
    };
    let sign = if n < 0. { "-" } else { "" };
    let point = if rest.is_empty() { "" } else { "." };
    format!("{sign}{whole}{point}{rest}%")
}

/// What is typed to get the number `n` in a cell with this format. `None` if that is the
/// number itself.
pub(crate) fn number_text(wb: &Workbook, n: f64, code: &str) -> Option<String> {
    if is_percent(code) {
        return n
            .is_finite()
            .then(|| wb.region.signs().of_plain(share_text(n)));
    }
    date_pattern(code)?;
    let reads = |text: &str| {
        let read = read(text, wb.region, wb.date_1904);
        read.is_some_and(|read| read.number == n)
    };
    let seconds = (n.fract() * f64::from(SECONDS_OF_DAY)).round();
    if !shows_days(code) {
        if !(0. ..=9999.).contains(&n) {
            return None;
        }
        let seconds = (n * f64::from(SECONDS_OF_DAY)).round() as u32;
        return Some(time_text(seconds)).filter(|text| reads(text));
    }
    let date = excel_serial_to_date_parts(n.floor(), wb.date_1904)?;
    let time = match n.fract() == 0. {
        true => String::new(),
        false => format!(" {}", time_text(seconds as u32)),
    };
    let iso = format!("{:04}-{:02}-{:02}{time}", date.0, date.1, date.2);
    let own = wb.region.dates.map(|style| style.write(date) + &time);
    own.filter(|text| reads(text))
        .or_else(|| reads(&iso).then_some(iso))
}

fn time_text(seconds: u32) -> String {
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match second {
        0 => format!("{hour:02}:{minute:02}"),
        _ => format!("{hour:02}:{minute:02}:{second:02}"),
    }
}

impl Workbook {
    /// Whether `text` must be shown with a leading `'` while editing, because typing it back
    /// without one would store a formula, number, boolean or error instead of this text.
    pub fn text_needs_quote_prefix(&self, text: &str) -> bool {
        text.starts_with(['=', '\'']) || !matches!(typed(self, 0, text).0, CellValue::Text(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_with_a_decimal_comma_are_read() {
        let region = Region {
            has_decimal_comma: Some(true),
            ..Default::default()
        };
        let french = Region {
            thousands: Some('\u{202f}'),
            ..region
        };
        for (typed, wanted) in [("1 234,5", Some("1,234.5")), ("1.234", None)] {
            assert_eq!(french.standard(typed).as_deref(), wanted, "{typed}");
        }
        assert_eq!(french.plain("١٬٢٣٤٫٥"), "1 234,5");
        let arabic = french.plain("١٬٢٣٤٫٥");
        assert_eq!(french.standard(&arabic).as_deref(), Some("1,234.5"));
        assert_eq!(region.plain("١٬٢٣٤٫٥"), "1.234,5");
        for (typed, wanted) in [
            ("1,5", Some("1.5")),
            ("-1.234", Some("-1,234")),
            ("1.234.567,25", Some("1,234,567.25")),
            ("100 200", None),
            (",5", Some(".5")),
            ("1,5E3", Some("1.5E3")),
            ("12,5 %", Some("12.5 %")),
            ("1500", Some("1500")),
            ("31.12.2025", None),
            ("1.5", None),
            ("1.23", None),
            ("1,234,567", None),
            ("1,234.5", None),
            ("0.123", None),
            ("1,", None),
            ("abc 1,5", Some("abc 1,5")),
            ("8:30", Some("8:30")),
        ] {
            assert_eq!(region.standard(typed).as_deref(), wanted, "{typed}");
        }
        assert_eq!(Region::default().standard("1.5").as_deref(), Some("1.5"));
    }

    /// As in Switzerland, where a point stands before the parts of one.
    #[test]
    fn apostrophes_between_the_thousands_are_read() {
        let swiss = Region {
            has_decimal_comma: Some(false),
            thousands: Some('’'),
            ..Default::default()
        };
        for (typed, wanted) in [
            ("1’234.50", "1,234.50"),
            ("-1'234'567", "-1,234,567"),
            ("1’234 %", "1,234 %"),
            ("1,234.5", "1,234.5"),
            ("1234.5", "1234.5"),
            // Not between groups of three.
            ("1’23", "1’23"),
            ("5'11", "5'11"),
            ("1’234’5", "1’234’5"),
            ("1’234,5", "1’234,5"),
            ("0’123", "0’123"),
            ("l’été", "l’été"),
        ] {
            assert_eq!(swiss.standard(typed).as_deref(), Some(wanted), "{typed}");
        }
        assert_eq!(swiss.shown_number("(1’234.50)").unwrap(), "(1,234.50)");
        assert_eq!(swiss.shown_number("1.50").unwrap(), "1.50");
        let english = Region {
            thousands: Some(','),
            ..swiss
        };
        assert_eq!(english.standard("1’234").unwrap(), "1’234");
    }

    #[test]
    fn a_region_has_two_different_signs() {
        let signs = |comma, thousands| {
            let region = Region {
                has_decimal_comma: comma,
                thousands,
                ..Default::default()
            };
            let signs = region.signs();
            (signs.decimal, signs.thousands)
        };
        assert_eq!(signs(None, Some(' ')), ('.', ','));
        assert_eq!(signs(Some(true), None), (',', '.'));
        assert_eq!(signs(Some(true), Some(',')), (',', '.'));
        assert_eq!(signs(Some(true), Some('\u{202f}')), (',', '\u{a0}'));
        assert_eq!(signs(Some(false), Some('’')), ('.', '’'));
        assert_eq!(signs(Some(false), Some('٬')), ('.', ','));
    }

    #[test]
    fn regions_say_how_dates_are_written() {
        for (pattern, order, separator) in [
            ("dd/MM/yyyy", DateOrder::DayFirst, '/'),
            ("M/d/yyyy", DateOrder::MonthFirst, '/'),
            ("yyyy-MM-dd", DateOrder::YearFirst, '-'),
            ("dd.MM.yy", DateOrder::DayFirst, '.'),
            ("d\u{200f}/M\u{200f}/yyyy", DateOrder::DayFirst, '/'),
            ("yyyy. MM. dd.", DateOrder::YearFirst, '.'),
            ("dd MM yyyy", DateOrder::DayFirst, '/'),
            ("d.M.yyyy 'd.'", DateOrder::DayFirst, '.'),
        ] {
            let style = DateStyle::from_pattern(pattern).unwrap();
            assert_eq!(
                (style.order, style.separator),
                (order, separator),
                "{pattern}"
            );
        }
        for pattern in ["", "yyyy/dd/MM", "dd/MM", "dddd, d MMMM"] {
            assert_eq!(DateStyle::from_pattern(pattern), None, "{pattern}");
        }
    }
}
