//! Excel / SpreadsheetML number, date, currency, percentage, Arabic locale,
//! conditional section, and Hijri (Umm al-Qura + Kuwaiti tabular) formatting.

use chrono::{Datelike, NaiveDate, Weekday};

use crate::decimal::{self, Decimal, Rounding};
use crate::hijri::{self, HijriCalendar, HijriLang};
use crate::model::{CellValue, Color};
use crate::typing::Signs;

/// Formatted display string plus optional format-driven color override (e.g. `[Red]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedCell {
    pub text: String,
    pub color: Option<Color>,
}

/// Built-in ECMA-376 Excel number format IDs (0..49).
pub fn builtin_format_code(id: u32) -> Option<&'static str> {
    match id {
        0 => Some("General"),
        1 => Some("0"),
        2 => Some("0.00"),
        3 => Some("#,##0"),
        4 => Some("#,##0.00"),
        5 => Some("$#,##0_);($#,##0)"),
        6 => Some("$#,##0_);[Red]($#,##0)"),
        7 => Some("$#,##0.00_);($#,##0.00)"),
        8 => Some("$#,##0.00_);[Red]($#,##0.00)"),
        9 => Some("0%"),
        10 => Some("0.00%"),
        11 => Some("0.00E+00"),
        12 => Some("# ?/?"),
        13 => Some("# ??/??"),
        14 => Some("yyyy-mm-dd"),
        15 => Some("d-mmm-yy"),
        16 => Some("d-mmm"),
        17 => Some("mmm-yy"),
        18 => Some("h:mm AM/PM"),
        19 => Some("h:mm:ss AM/PM"),
        20 => Some("h:mm"),
        21 => Some("h:mm:ss"),
        22 => Some("yyyy-mm-dd h:mm"),
        37 => Some("#,##0 ;(#,##0)"),
        38 => Some("#,##0 ;[Red](#,##0)"),
        39 => Some("#,##0.00;(#,##0.00)"),
        40 => Some("#,##0.00;[Red](#,##0.00)"),
        44 => Some("$#,##0.00"),
        45 => Some("mm:ss"),
        46 => Some("[h]:mm:ss"),
        47 => Some("mmss.0"),
        48 => Some("##0.0E+0"),
        49 => Some("@"),
        _ => None,
    }
}

/// Whether numbers with this code have no format of their own.
pub(crate) fn is_general(code: Option<&str>) -> bool {
    let code = code.unwrap_or_default().trim();
    code.is_empty() || code.eq_ignore_ascii_case("General")
}

/// Formats a floating-point number using Excel's `General` rules: at most 11 characters
/// besides the minus, and digits with an exponent if that is not enough.
pub fn format_general_number(v: f64) -> String {
    if !v.is_finite() {
        return "#NUM!".to_string();
    }
    let number = Decimal::of(v);
    // `0.` takes as much room as a digit and the point.
    let places = (9 - number.exponent().max(0)).max(0);
    let number = if number.exponent() < -4 {
        // Without zeros between, a small number may fit as well.
        let short = number.rounded(12, Rounding::Nearest);
        let fits = number.exponent() >= -9 && short.places() <= 9;
        let digits = number.rounded_to(6);
        if fits {
            short
        } else if digits.exponent() < -4 {
            return exponential(v, digits);
        } else {
            digits
        }
    } else {
        number.rounded(places, Rounding::Nearest)
    };
    if number.exponent() > 10 {
        return exponential(v, Decimal::of(v).rounded_to(6));
    }
    plain(v, number)
}

/// A number as formulas make a text of it, for example in `A1&""`: like `General`, but
/// with all of its 15 digits.
pub fn plain_number(v: f64) -> String {
    if !v.is_finite() {
        return "#NUM!".to_string();
    }
    let number = Decimal::of(v);
    if number.exponent() > 14 || (number.exponent() < -4 && number.places() > 9) {
        return exponential(v, number);
    }
    plain(v, number)
}

/// All digits of `number` with the sign of `v`.
pub(crate) fn plain(v: f64, number: Decimal) -> String {
    let text = number.fixed(number.places());
    if v < 0.0 && !number.is_zero() {
        format!("-{text}")
    } else {
        text
    }
}

/// `1.23457E+11`, with the sign of `v`.
pub(crate) fn exponential(v: f64, number: Decimal) -> String {
    let sign = if v < 0.0 { "-" } else { "" };
    let exponent = number.exponent();
    let digits = number.shifted(-exponent);
    let digits = digits.fixed(digits.places());
    let exponent_sign = if exponent < 0 { '-' } else { '+' };
    format!(
        "{sign}{digits}E{exponent_sign}{:02}",
        exponent.unsigned_abs()
    )
}

/// Formats a `CellValue` according to an optional Excel format code string, with the signs
/// that a file has. For people, use `format_value_with`.
pub fn format_value(
    value: &CellValue,
    format_code: Option<&str>,
    date_1904: bool,
) -> FormattedCell {
    format_value_with(value, format_code, date_1904, Signs::default())
}

/// The same with the signs of a region in the numbers.
pub fn format_value_with(
    value: &CellValue,
    format_code: Option<&str>,
    date_1904: bool,
    signs: Signs,
) -> FormattedCell {
    let code = format_code.unwrap_or("General").trim();
    match value {
        CellValue::Empty => FormattedCell {
            text: String::new(),
            color: None,
        },
        CellValue::Bool(b) => FormattedCell {
            text: if *b { "TRUE" } else { "FALSE" }.to_string(),
            color: None,
        },
        CellValue::Error(e) => FormattedCell {
            text: e.as_str().to_string(),
            color: Some(Color::rgb(185, 28, 28)),
        },
        CellValue::Text(s) => format_text_section(s, code),
        CellValue::RichText(runs) => {
            let plain: String = runs.iter().map(|r| r.text.as_ref()).collect();
            format_text_section(&plain, code)
        }
        CellValue::Number(n) => format_number(*n, code, date_1904, signs, &mut None),
    }
}

fn split_sections(code: &str) -> Vec<&str> {
    let mut sections = Vec::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in code.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                sections.push(&code[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    sections.push(&code[start..]);
    sections
}

fn render_text_pattern(pattern: &str, text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut in_quotes = false;
    while i < chars.len() {
        let ch = chars[i];
        if !in_quotes && ch == '\\' {
            if let Some(&next) = chars.get(i + 1) {
                out.push(next);
            }
            i += 2;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if in_quotes {
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '_' || ch == '*' {
            i += 2;
            continue;
        }
        if ch == '@' {
            out.push_str(text);
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn format_text_section(text: &str, code: &str) -> FormattedCell {
    let sections = split_sections(code);
    if sections.len() >= 4 && !contains_unquoted_at(sections[3]) {
        // The section for text says what to show in its place, which is nothing in `;;;`.
        let (section, color, ..) = extract_brackets(sections[3]);
        if !section.trim().eq_ignore_ascii_case("General") {
            return FormattedCell {
                text: render_text_pattern(&section, text),
                color,
            };
        }
    }
    let candidate = if sections.len() >= 4 {
        Some(sections[3])
    } else if sections.len() == 1 && contains_unquoted_at(sections[0]) {
        Some(sections[0])
    } else {
        None
    };

    if let Some(sec_raw) = candidate {
        let (sec, color, _, _, _) = extract_brackets(sec_raw);
        if contains_unquoted_at(&sec) {
            return FormattedCell {
                text: render_text_pattern(&sec, text),
                color,
            };
        }
    }
    FormattedCell {
        text: text.to_string(),
        color: None,
    }
}

fn contains_unquoted_at(s: &str) -> bool {
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            '@' if !in_quotes => return true,
            _ => {}
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
enum SectionCond {
    Ge(f64),
    Le(f64),
    Gt(f64),
    Lt(f64),
    Eq(f64),
    Ne(f64),
}

impl SectionCond {
    fn matches(self, v: f64) -> bool {
        match self {
            Self::Ge(x) => v >= x,
            Self::Le(x) => v <= x,
            Self::Gt(x) => v > x,
            Self::Lt(x) => v < x,
            Self::Eq(x) => (v - x).abs() < 1e-12,
            Self::Ne(x) => (v - x).abs() >= 1e-12,
        }
    }
}

fn parse_condition(inner: &str) -> Option<SectionCond> {
    let s = inner.trim();
    if let Some(rest) = s.strip_prefix(">=") {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Ge);
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Le);
    }
    if let Some(rest) = s.strip_prefix("<>") {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Ne);
    }
    if let Some(rest) = s.strip_prefix('>') {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Gt);
    }
    if let Some(rest) = s.strip_prefix('<') {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Lt);
    }
    if let Some(rest) = s.strip_prefix('=') {
        return rest.trim().parse::<f64>().ok().map(SectionCond::Eq);
    }
    None
}

#[derive(Debug, Default)]
struct LocaleHints {
    elapsed_minutes: bool,
    hijri: Option<HijriCalendar>,
    arabic_digits: bool,
    arabic_lang: bool,
    currency_symbol: Option<String>,
}

/// Extracts `[Red]`, `[>=1000]`, `[$-...]`, `[$ر.س-401]`, `[~hijri]`, etc.
fn extract_brackets(
    section: &str,
) -> (
    String,
    Option<Color>,
    LocaleHints,
    bool,
    Option<SectionCond>,
) {
    let mut out = String::with_capacity(section.len());
    let mut color = None;
    let mut hints = LocaleHints::default();
    let mut is_elapsed_hour = false;
    let mut condition = None;

    let chars: Vec<char> = section.chars().collect();
    let mut i = 0usize;
    let mut in_quotes = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_quotes && ch == '[' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                let inner: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                let lower = inner.to_ascii_lowercase();
                if lower == "h" || lower == "hh" {
                    is_elapsed_hour = true;
                    out.push_str(&inner);
                } else if matches!(lower.as_str(), "m" | "mm") {
                    hints.elapsed_minutes = true;
                    out.push_str(&inner);
                } else if lower == "~hijri" || lower == "hijri" {
                    hints.hijri = Some(HijriCalendar::UmmAlQura);
                } else if let Some(cond) = parse_condition(&inner) {
                    condition = Some(cond);
                } else if let Some(c) = parse_bracket_color(&lower) {
                    color = Some(c);
                } else if let Some(rest) = inner.strip_prefix('$') {
                    let (sym, lcid) = match rest.split_once('-') {
                        Some((s, l)) => (s, l),
                        None => (rest, ""),
                    };
                    if !sym.is_empty() {
                        hints.currency_symbol = Some(sym.to_string());
                        if crate::text::is_rtl_text(sym) {
                            hints.arabic_lang = true;
                        }
                        out.push('"');
                        out.push_str(sym);
                        out.push('"');
                    }
                    let lcid_upper = lcid.to_ascii_uppercase();
                    if is_arabic_lcid(&lcid_upper) {
                        hints.arabic_lang = true;
                    }
                    // Excel LCID calendar byte (bits 16..23):
                    //   0x01 = Localized Gregorian (NOT Hijri!)
                    //   0x06 = Hijri (Kuwaiti / Islamic tabular)
                    //   0x17 = Umm al-Qura Hijri
                    // Number shape nibble (bits 24..31): 0x02 or 0x03 = native (Arabic-Indic) digits.
                    if lcid_upper.len() >= 6 {
                        if let Ok(code_num) = u32::from_str_radix(&lcid_upper, 16) {
                            let cal_id = (code_num >> 16) & 0xFF;
                            let num_shape = (code_num >> 24) & 0xFF;
                            match cal_id {
                                0x06 => hints.hijri = Some(HijriCalendar::Tabular),
                                0x17 => hints.hijri = Some(HijriCalendar::UmmAlQura),
                                _ => {}
                            }
                            if num_shape == 0x02 || num_shape == 0x03 {
                                hints.arabic_digits = true;
                            }
                        }
                    }
                }
                i += end_rel + 2;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }

    (out, color, hints, is_elapsed_hour, condition)
}

fn is_arabic_lcid(lcid_upper: &str) -> bool {
    let tail = if lcid_upper.len() >= 4 {
        &lcid_upper[lcid_upper.len() - 4..]
    } else {
        lcid_upper
    };
    matches!(
        tail,
        "0401"
            | "401"
            | "0801"
            | "801"
            | "0C01"
            | "C01"
            | "1001"
            | "1401"
            | "1801"
            | "1C01"
            | "2001"
            | "2401"
            | "2801"
            | "2C01"
            | "3001"
            | "3401"
            | "3801"
            | "3C01"
            | "4001"
            | "0001"
    )
}

fn parse_bracket_color(lower: &str) -> Option<Color> {
    match lower {
        "black" => Some(Color::rgb(0, 0, 0)),
        "white" => Some(Color::rgb(255, 255, 255)),
        "red" => Some(Color::rgb(198, 40, 40)),
        "green" => Some(Color::rgb(27, 138, 62)),
        "blue" => Some(Color::rgb(21, 101, 192)),
        "yellow" => Some(Color::rgb(180, 130, 0)),
        "magenta" => Some(Color::rgb(156, 39, 176)),
        "cyan" => Some(Color::rgb(0, 131, 143)),
        _ => None,
    }
}

/// Use exactly the section, percent scaling and optional digits used by the display.
pub(crate) fn as_shown(value: f64, code: &str) -> f64 {
    let mut places = None;
    format_number(value, code, false, Signs::default(), &mut places);
    places.map_or(value, |digits| {
        decimal::round(value, digits, Rounding::Nearest)
    })
}

fn format_number(
    value: f64,
    code: &str,
    date_1904: bool,
    signs: Signs,
    places: &mut Option<i32>,
) -> FormattedCell {
    if !value.is_finite() {
        return FormattedCell {
            text: "#NUM!".to_string(),
            color: Some(Color::rgb(185, 28, 28)),
        };
    }
    if code.is_empty() || code.eq_ignore_ascii_case("General") {
        return FormattedCell {
            text: signs.of_plain(format_general_number(value)),
            color: None,
        };
    }

    let sections = split_sections(code);
    let parsed_sections: Vec<_> = sections.iter().map(|s| extract_brackets(s)).collect();
    let has_conditions = parsed_sections.iter().any(|p| p.4.is_some());

    let (chosen_idx, auto_negative_sign) = if has_conditions {
        // Evaluate conditional sections in order; fall back to first unconditional section.
        let mut found = None;
        for (idx, p) in parsed_sections.iter().enumerate() {
            if let Some(cond) = p.4 {
                if cond.matches(value) {
                    found = Some((idx, value < 0.0));
                    break;
                }
            }
        }
        if let Some(hit) = found {
            hit
        } else if let Some(idx) = parsed_sections.iter().position(|p| p.4.is_none()) {
            (idx, value < 0.0)
        } else {
            return FormattedCell {
                text: signs.of_plain(format_general_number(value)),
                color: None,
            };
        }
    } else if value < 0.0 {
        if sections.len() >= 2 {
            (1, false)
        } else {
            (0, true)
        }
    } else if value == 0.0 && sections.len() >= 3 {
        (2, false)
    } else {
        (0, false)
    };

    if sections.len() > 1 && sections[chosen_idx].trim().is_empty() {
        // `0;;` hides negative numbers and zero.
        return FormattedCell {
            text: String::new(),
            color: None,
        };
    }
    let (clean, color, mut hints, is_elapsed_hour, _) = extract_brackets(sections[chosen_idx]);

    // Excel's `B2` prefix selects the Kuwaiti / Islamic tabular Hijri calendar.
    let clean_trimmed = clean.trim();
    let effective_fmt = if let Some(rest) = clean_trimmed
        .strip_prefix("B2")
        .or_else(|| clean_trimmed.strip_prefix("b2"))
    {
        if hints.hijri.is_none() {
            hints.hijri = Some(HijriCalendar::Tabular);
        }
        rest
    } else if let Some(rest) = clean_trimmed
        .strip_prefix("B1")
        .or_else(|| clean_trimmed.strip_prefix("b1"))
    {
        rest
    } else {
        clean_trimmed
    };

    // Arabic digits do not depend on the region.
    let signs = if hints.arabic_digits {
        Signs::default()
    } else {
        signs
    };
    if effective_fmt.eq_ignore_ascii_case("General") || effective_fmt.is_empty() {
        let mut t = signs.of_plain(format_general_number(if auto_negative_sign {
            value
        } else {
            value.abs()
        }));
        if hints.arabic_digits {
            t = hijri::to_arabic_indic_digits(&t);
        }
        return FormattedCell { text: t, color };
    }

    if is_date_time_format(effective_fmt) {
        let mut text = format_date_time(value, effective_fmt, date_1904, &hints, is_elapsed_hour);
        if hints.arabic_digits {
            text = hijri::to_arabic_indic_digits(&text);
        }
        return FormattedCell { text, color };
    }

    let num_val = if auto_negative_sign {
        value
    } else {
        value.abs()
    };
    let minus = auto_negative_sign && value < 0.0;
    let mut text = match format_fraction_pattern(value.abs(), effective_fmt, minus) {
        Some(fraction) => fraction,
        None => format_numeric_pattern(num_val, effective_fmt, minus, signs, places),
    };
    if hints.arabic_digits {
        text = hijri::to_arabic_indic_digits(&text);
    }
    FormattedCell { text, color }
}

/// Calendar dates, excluding time-only and elapsed-time formats.
pub fn is_calendar_date(code: &str) -> bool {
    let first = code.split(';').next().unwrap_or_default();
    let (clean, ..) = extract_brackets(first);
    if !is_date_time_format(&clean) {
        return false;
    }
    let (mut in_quotes, mut escaped) = (false, false);
    let mut signs = String::new();
    for ch in clean.chars() {
        match ch {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            _ if in_quotes => {}
            _ => signs.push(ch.to_ascii_lowercase()),
        }
    }
    // Without hours or seconds an `m` is a month, unless it counts minutes.
    let first = first.to_ascii_lowercase();
    let is_month = !signs.contains(['h', 's']) && !first.contains("[m]") && !first.contains("[mm]");
    signs.contains(['y', 'd']) || (is_month && signs.contains('m'))
}

/// The part of `code` for positive numbers without its brackets, if it is for dates or
/// times, and whether its hours go on after a day.
pub(crate) fn date_pattern(code: &str) -> Option<(String, bool)> {
    let first = split_sections(code).into_iter().next()?;
    let (clean, _, _, elapsed, _) = extract_brackets(first);
    is_date_time_format(&clean).then_some((clean, elapsed))
}

/// Whether `code` shows a part of a hundred, such as 5% for 0.05.
pub(crate) fn is_percent(code: &str) -> bool {
    let first = split_sections(code).into_iter().next().unwrap_or_default();
    let (clean, ..) = extract_brackets(first);
    let (mut in_quotes, mut escaped, mut signs) = (false, false, 0);
    for ch in clean.chars() {
        match ch {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            '%' if !in_quotes => signs += 1,
            _ => {}
        }
    }
    signs == 1
}

/// Whether `code` shows dates of the Hijri calendar.
pub(crate) fn is_hijri(code: &str) -> bool {
    split_sections(code).into_iter().any(|section| {
        let (clean, _, hints, ..) = extract_brackets(section);
        hints.hijri.is_some() || clean.trim().to_ascii_lowercase().starts_with("b2")
    })
}

/// Checks if a format pattern contains date/time tokens outside quoted literals.
pub fn is_date_time_format(pattern: &str) -> bool {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut has_date_token = false;
    let mut has_num_token = false;
    // In `ss.000` the zeros stand for parts of a second.
    let mut after_seconds = false;
    let mut in_second_part = false;

    for ch in pattern.chars() {
        let was_seconds = std::mem::replace(&mut after_seconds, matches!(ch, 's' | 'S'));
        let was_part = std::mem::take(&mut in_second_part);
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            _ if in_quotes => {}
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                has_date_token = true;
            }
            '.' if was_seconds => in_second_part = true,
            '0' if was_part => in_second_part = true,
            '#' | '0' | '?' | '%' => {
                has_num_token = true;
            }
            _ => {}
        }
    }
    has_date_token && !has_num_token
}

const EN_MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const EN_MONTHS_FULL: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const AR_GREG_MONTHS: [&str; 12] = [
    "يناير",
    "فبراير",
    "مارس",
    "أبريل",
    "مايو",
    "يونيو",
    "يوليو",
    "أغسطس",
    "سبتمبر",
    "أكتوبر",
    "نوفمبر",
    "ديسمبر",
];
/// The name of a Gregorian month from 1 to 12.
pub fn month_name(month: u32, arabic: bool) -> &'static str {
    let names = match arabic {
        true => AR_GREG_MONTHS,
        false => EN_MONTHS_FULL,
    };
    let at = month.checked_sub(1).map(|at| at as usize);
    at.and_then(|at| names.get(at)).copied().unwrap_or("")
}

const EN_DAYS_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const EN_DAYS_FULL: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const AR_DAYS_FULL: [&str; 7] = [
    "الاثنين",
    "الثلاثاء",
    "الأربعاء",
    "الخميس",
    "الجمعة",
    "السبت",
    "الأحد",
];

fn format_date_time(
    serial: f64,
    pattern: &str,
    date_1904: bool,
    hints: &LocaleHints,
    is_elapsed_hour: bool,
) -> String {
    // Excel rounds the seconds to what the format shows of them, and cuts off minutes
    // and hours after that.
    let decimals = second_places(pattern);
    let per_second = 10_u64.pow(decimals as u32);
    // The binary value of a time today is exact to about a microsecond.
    let exact = (serial.fract().abs() * 86_400.0 * 1e5).round() as u64;
    let step = 100_000 / per_second;
    let mut parts = (exact + step / 2) / step;
    let mut serial = serial;
    if parts >= 86_400 * per_second && shows_time(pattern) {
        parts = 0;
        serial = serial.floor() + 1.0;
    }

    let Some((gy, gm, gd)) = hijri::excel_serial_to_date_parts(serial, date_1904) else {
        return "####".to_string();
    };
    let greg_opt = hijri::excel_serial_to_gregorian(serial, date_1904);
    let hijri_date = match (hints.hijri, greg_opt) {
        (Some(cal), Some(g)) => hijri::from_gregorian_with_calendar(g, cal),
        _ => None,
    };

    let (year, month, day) = if let Some(h) = hijri_date {
        (h.year, h.month as u32, h.day as u32)
    } else {
        (gy, gm, gd)
    };

    let total_secs = (parts / per_second) as u32;
    let second_part = parts % per_second;
    let hours_24 = (total_secs / 3600) % 24;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    let has_ampm = pattern.to_ascii_lowercase().contains("am/pm")
        || pattern.to_ascii_lowercase().contains("a/p");
    let hours_12 = match hours_24 % 12 {
        0 => 12,
        h => h,
    };

    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut prev_was_hour = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            if i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                out.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            continue;
        }
        if ch == '_' {
            out.push(' ');
            i += 2;
            continue;
        }
        if ch == '*' {
            i += 2;
            continue;
        }

        let rest: String = chars[i..].iter().collect();
        let rest_lower = rest.to_ascii_lowercase();
        if rest_lower.starts_with("am/pm") {
            let suffix = if hints.arabic_lang {
                if hours_24 < 12 {
                    "ص"
                } else {
                    "م"
                }
            } else if hours_24 < 12 {
                "AM"
            } else {
                "PM"
            };
            out.push_str(suffix);
            i += 5;
            prev_was_hour = false;
            continue;
        }
        if rest_lower.starts_with("a/p") {
            out.push(if hours_24 < 12 { 'A' } else { 'P' });
            i += 3;
            prev_was_hour = false;
            continue;
        }

        let lower = ch.to_ascii_lowercase();
        if matches!(lower, 'y' | 'm' | 'd' | 'h' | 's') {
            let mut count = 1usize;
            while i + count < chars.len() && chars[i + count].to_ascii_lowercase() == lower {
                count += 1;
            }
            let next_is_sec = {
                let mut k = i + count;
                while k < chars.len() && chars[k] == ':' {
                    k += 1;
                }
                k < chars.len() && chars[k].eq_ignore_ascii_case(&'s')
            };

            match lower {
                'y' => {
                    if count <= 2 {
                        out.push_str(&format!("{:02}", year.rem_euclid(100)));
                    } else {
                        out.push_str(&format!("{:04}", year));
                    }
                    prev_was_hour = false;
                }
                'm' => {
                    if hints.elapsed_minutes {
                        let total = serial.floor() as u64 * 1440 + u64::from(total_secs / 60);
                        out.push_str(&format!("{total:0count$}"));
                    } else if prev_was_hour || next_is_sec {
                        if count == 1 {
                            out.push_str(&minutes.to_string());
                        } else {
                            out.push_str(&format!("{minutes:02}"));
                        }
                    } else {
                        let m_idx = (month.saturating_sub(1) as usize).min(11);
                        match count {
                            1 => out.push_str(&month.to_string()),
                            2 => out.push_str(&format!("{month:02}")),
                            3 => {
                                if hijri_date.is_some() {
                                    let lang = if hints.arabic_lang {
                                        HijriLang::Arabic
                                    } else {
                                        HijriLang::English
                                    };
                                    out.push_str(hijri::month_short(month as u8, lang));
                                } else if hints.arabic_lang {
                                    out.push_str(AR_GREG_MONTHS[m_idx]);
                                } else {
                                    out.push_str(EN_MONTHS_SHORT[m_idx]);
                                }
                            }
                            _ => {
                                if hijri_date.is_some() {
                                    let lang = if hints.arabic_lang {
                                        HijriLang::Arabic
                                    } else {
                                        HijriLang::English
                                    };
                                    out.push_str(hijri::month_full(month as u8, lang));
                                } else if hints.arabic_lang {
                                    out.push_str(AR_GREG_MONTHS[m_idx]);
                                } else {
                                    out.push_str(EN_MONTHS_FULL[m_idx]);
                                }
                            }
                        }
                    }
                    prev_was_hour = false;
                }
                'd' => {
                    let wd = greg_opt.map(weekday_index).unwrap_or(2);
                    match count {
                        1 => out.push_str(&day.to_string()),
                        2 => out.push_str(&format!("{day:02}")),
                        3 => {
                            if hints.arabic_lang {
                                out.push_str(AR_DAYS_FULL[wd]);
                            } else {
                                out.push_str(EN_DAYS_SHORT[wd]);
                            }
                        }
                        _ => {
                            if hints.arabic_lang {
                                out.push_str(AR_DAYS_FULL[wd]);
                            } else {
                                out.push_str(EN_DAYS_FULL[wd]);
                            }
                        }
                    }
                    prev_was_hour = false;
                }
                'h' => {
                    let h = if is_elapsed_hour {
                        (serial.floor() as u32) * 24 + hours_24
                    } else if has_ampm {
                        hours_12
                    } else {
                        hours_24
                    };
                    if count == 1 {
                        out.push_str(&h.to_string());
                    } else {
                        out.push_str(&format!("{h:02}"));
                    }
                    prev_was_hour = true;
                }
                's' => {
                    if count == 1 {
                        out.push_str(&seconds.to_string());
                    } else {
                        out.push_str(&format!("{seconds:02}"));
                    }
                    let zeros = zeros_after_point(&chars[i + count..]);
                    if zeros > 0 {
                        // Excel has no more than three of them.
                        out.push_str(&format!(".{second_part:0decimals$}"));
                        out.extend(std::iter::repeat_n('0', zeros.saturating_sub(decimals)));
                        count += 1 + zeros;
                    }
                    prev_was_hour = false;
                }
                _ => {}
            }
            i += count;
        } else {
            out.push(ch);
            if ch != ':' {
                prev_was_hour = false;
            }
            i += 1;
        }
    }

    out
}

/// How many zeros follow in `.000`.
fn zeros_after_point(chars: &[char]) -> usize {
    match chars.split_first() {
        Some(('.', rest)) => rest.iter().take_while(|c| **c == '0').count(),
        _ => 0,
    }
}

/// The letters of a pattern for dates, without quoted text.
fn date_letters(pattern: &str) -> Vec<char> {
    let mut letters = Vec::new();
    let mut quoted = false;
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => quoted = !quoted,
            '\\' if !quoted => {
                chars.next();
            }
            _ if !quoted => letters.push(ch.to_ascii_lowercase()),
            _ => {}
        }
    }
    letters
}

/// How many decimals of a second a pattern shows: 2 for `mm:ss.00`, and 3 at most.
fn second_places(pattern: &str) -> usize {
    let letters = date_letters(pattern);
    let after = (1..letters.len()).filter(|&i| letters[i - 1] == 's');
    let zeros = after.map(|i| zeros_after_point(&letters[i..])).max();
    zeros.unwrap_or(0).min(3)
}

fn shows_time(pattern: &str) -> bool {
    date_letters(pattern).iter().any(|c| matches!(c, 'h' | 's'))
}

fn weekday_index(d: NaiveDate) -> usize {
    match d.weekday() {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
        Weekday::Sat => 5,
        Weekday::Sun => 6,
    }
}

fn format_numeric_pattern(
    raw_val: f64,
    pattern: &str,
    prepend_minus: bool,
    signs: Signs,
    places: &mut Option<i32>,
) -> String {
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut core = String::new();
    let mut seen_digit_token = false;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut is_percent = false;
    let mut is_scientific = false;
    let mut as_it_is = false;
    // `E+00` always shows the exponent's sign; `E-00` only shows a minus.
    let mut exp_always_signed = true;
    let mut exp_min_digits = 1usize;

    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            if seen_digit_token {
                suffix.push(ch);
            } else {
                prefix.push(ch);
            }
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if in_quotes {
            if seen_digit_token {
                suffix.push(ch);
            } else {
                prefix.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '_' || ch == '*' {
            i += 2;
            continue;
        }
        // `General" kg"` and `"No. "@` show the number as it is.
        let general = matches!(ch, 'G' | 'g')
            && chars[i..]
                .iter()
                .take(7)
                .collect::<String>()
                .eq_ignore_ascii_case("General");
        if (general || ch == '@') && !seen_digit_token {
            seen_digit_token = true;
            as_it_is = true;
            i += if general { 7 } else { 1 };
            continue;
        }
        if matches!(ch, '0' | '#' | '?' | '.' | ',') {
            seen_digit_token = true;
            core.push(ch);
            i += 1;
            continue;
        }
        if ch == '%' {
            is_percent = true;
            suffix.push('%');
            i += 1;
            continue;
        }
        if (ch == 'E' || ch == 'e')
            && seen_digit_token
            && matches!(chars.get(i + 1), Some('+' | '-'))
        {
            is_scientific = true;
            exp_always_signed = chars.get(i + 1) == Some(&'+');
            i += 2;
            let mut zeros = 0usize;
            while i < chars.len() && matches!(chars[i], '0' | '#') {
                if chars[i] == '0' {
                    zeros += 1;
                }
                i += 1;
            }
            // A code in Excel has 255 characters. More than 65,535 cannot be written.
            exp_min_digits = zeros.clamp(1, 255);
            continue;
        }
        if seen_digit_token {
            suffix.push(ch);
        } else {
            prefix.push(ch);
        }
        i += 1;
    }

    // Count trailing scaling commas at the end of `core` (e.g. `0.0,,` or `#,##0,`).
    let trailing_commas = core.chars().rev().take_while(|&c| c == ',').count();
    let core_clean = &core[..core.len() - trailing_commas];

    let scale = if is_percent { 2 } else { 0 } - 3 * trailing_commas.min(100) as i32;
    let mag = Decimal::of(raw_val).shifted(scale);

    let (int_pat, frac_pat) = match core_clean.split_once('.') {
        Some((a, b)) => (a, b),
        None => (core_clean, ""),
    };

    // Any remaining commas inside `int_pat` enable thousands grouping.
    let use_grouping = int_pat.contains(',');

    let min_int_digits = int_pat.chars().filter(|&c| c == '0').count();
    let max_frac_digits = frac_pat
        .chars()
        .filter(|&c| matches!(c, '0' | '#' | '?'))
        .count();
    let min_frac_digits = frac_pat.chars().filter(|&c| c == '0').count();

    let has_digits = core.contains(is_digit_placeholder);
    let formatted_num = if as_it_is {
        signs.of_plain(format_general_number(raw_val.abs()))
    } else if !has_digits {
        // Only text, such as `"none"`.
        String::new()
    } else if is_scientific {
        let int_slots = int_pat
            .chars()
            .filter(|&c| matches!(c, '0' | '#' | '?'))
            .count()
            .max(1);
        signs.of_plain(format_scientific(
            mag,
            int_slots,
            min_frac_digits,
            max_frac_digits,
            exp_always_signed,
            exp_min_digits,
        ))
    } else {
        *places = Some(max_frac_digits.min(350) as i32 + scale);
        let rounded = mag.fixed(max_frac_digits);
        let (int_part, frac_part) = match rounded.split_once('.') {
            Some((a, b)) => (a, b),
            None => (rounded.as_str(), ""),
        };

        // Only a `0` shows a zero: `"-"??` is a dash for it.
        let mut int_str = if int_part == "0" && min_int_digits == 0 {
            String::new()
        } else {
            int_part.to_string()
        };
        if int_str.len() < min_int_digits {
            int_str.insert_str(0, &"0".repeat(min_int_digits - int_str.len()));
        }
        if use_grouping && int_str.len() > 3 {
            int_str = insert_thousands_sep(&int_str, signs.thousands);
        }

        let mut frac_str = frac_part.to_string();
        while frac_str.len() > min_frac_digits && frac_str.ends_with('0') {
            frac_str.pop();
        }

        if frac_str.is_empty() {
            if int_str.is_empty() && max_frac_digits > 0 {
                "0".to_string()
            } else {
                int_str
            }
        } else {
            format!("{int_str}{}{frac_str}", signs.decimal)
        }
    };

    // What was rounded to zero has no minus.
    let is_zero = !formatted_num.contains(|c| matches!(c, '1'..='9'));
    let is_zero = is_zero && (has_digits || as_it_is);
    let sign = if prepend_minus && !is_zero { "-" } else { "" };
    format!("{sign}{prefix}{formatted_num}{suffix}")
}

/// The significant digits (no decimal point) and the exponent.
fn scientific_parts(mag: Decimal, significant: usize) -> (String, i32) {
    let rounded = mag.rounded_to(significant);
    (rounded.first_digits(significant), rounded.exponent())
}

/// Renders the number part of a scientific format such as `0.00E+00` (`1.23E+04`) or the
/// engineering form `##0.0E+0` (`12.3E+3`), where the exponent is a multiple of the
/// number of integer placeholders.
fn format_scientific(
    mag: Decimal,
    int_slots: usize,
    min_frac_digits: usize,
    max_frac_digits: usize,
    exp_always_signed: bool,
    exp_min_digits: usize,
) -> String {
    let step = int_slots.clamp(1, 15) as i32;
    let max_frac = max_frac_digits.min(30);
    let (digits, exp) = if mag.is_zero() {
        ("0".repeat(1 + max_frac), 0)
    } else {
        // How many digits sit before the decimal point depends on the exponent, and the
        // exponent can move when rounding carries (9.99 -> 10.0), so settle it first.
        let (_, mut raw_exp) = scientific_parts(mag, 1 + max_frac);
        let mut parts = (String::new(), raw_exp);
        for _ in 0..3 {
            let lead = raw_exp.rem_euclid(step) as usize;
            parts = scientific_parts(mag, 1 + lead + max_frac);
            if parts.1 == raw_exp {
                break;
            }
            raw_exp = parts.1;
        }
        parts
    };
    let lead = exp.rem_euclid(step) as usize;
    let shown_exp = exp - lead as i32;
    let split = (1 + lead).min(digits.len());
    let (int_str, frac_all) = digits.split_at(split);
    let mut frac_str: String = frac_all.chars().take(max_frac).collect();
    while frac_str.len() > min_frac_digits && frac_str.ends_with('0') {
        frac_str.pop();
    }
    let exp_sign = if shown_exp < 0 {
        "-"
    } else if exp_always_signed {
        "+"
    } else {
        ""
    };
    let exp_digits = format!(
        "{:0width$}",
        shown_exp.unsigned_abs(),
        width = exp_min_digits
    );
    if frac_str.is_empty() {
        format!("{int_str}E{exp_sign}{exp_digits}")
    } else {
        format!("{int_str}.{frac_str}E{exp_sign}{exp_digits}")
    }
}

fn is_digit_placeholder(c: char) -> bool {
    matches!(c, '0' | '#' | '?')
}

/// Renders a fraction format such as `# ?/?` (`1 1/2`), `# ??/??` or a fixed denominator
/// like `# ?/8` (`2 1/8`). Returns `None` when `pattern` is not a fraction format.
///
/// Excel pads the unused placeholder positions with spaces so fractions line up in a
/// column; a viewer cell is laid out on its own, so the padding is left out.
fn format_fraction_pattern(mag: f64, pattern: &str, prepend_minus: bool) -> Option<String> {
    if pattern
        .chars()
        .any(|c| matches!(c, '%' | '.' | 'E' | 'e' | '_' | '*' | '@'))
    {
        return None;
    }
    let (left, right) = pattern.split_once('/')?;
    if right.contains('/') {
        return None;
    }

    // Right of the slash: the denominator, either placeholders or a fixed number.
    let den_len = right
        .chars()
        .take_while(|c| is_digit_placeholder(*c) || c.is_ascii_digit())
        .count();
    if den_len == 0 {
        return None;
    }
    let (den_pat, suffix) = right.split_at(den_len);
    let fixed_den = if den_pat.chars().any(|c| matches!(c, '1'..='9')) {
        if !den_pat.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(
            den_pat
                .parse::<u64>()
                .ok()
                .filter(|d| (1..=99_999).contains(d))?,
        )
    } else {
        None
    };

    // Left of the slash: an optional integer part, a gap, then the numerator.
    let num_len = left
        .chars()
        .rev()
        .take_while(|c| is_digit_placeholder(*c))
        .count();
    if num_len == 0 {
        return None;
    }
    let before_num = &left[..left.len() - num_len];
    // Decode only the gap. An escaped placeholder elsewhere must not become a digit.
    let int_start = before_num
        .find(is_digit_placeholder)
        .unwrap_or(before_num.len());
    let (prefix, integer_and_gap) = before_num.split_at(int_start);
    if prefix.contains(['\\', '"'])
        || suffix.contains(['\\', '"'])
        || suffix.chars().any(is_digit_placeholder)
    {
        return None;
    }
    let gap_code = integer_and_gap.trim_start_matches(|c| is_digit_placeholder(c) || c == ',');
    let has_int = !integer_and_gap.is_empty();
    let mut gap = String::new();
    let mut chars = gap_code.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' => gap.push(ch),
            '\\' => gap.push(chars.next()?),
            '"' => loop {
                let literal = chars.next()?;
                if literal == '"' {
                    break;
                }
                gap.push(literal);
            },
            _ => return None,
        }
    }
    if has_int && gap.is_empty() {
        return None;
    }
    let show_zero = integer_and_gap[..integer_and_gap.len() - gap_code.len()].contains('0');

    let mag = decimal::to_15_digits(mag);
    let mut whole = if has_int { mag.floor() } else { 0.0 };
    let part = mag - whole;
    let (mut numerator, denominator) = match fixed_den {
        Some(d) => {
            let all = decimal::round(mag * d as f64, 0, Rounding::Nearest);
            ((all - whole * d as f64) as u64, d)
        }
        None => {
            // Closest fraction whose denominator fits the placeholders (at most 3 digits).
            let max_den = 10u64.pow(den_len.min(3) as u32) - 1;
            let mut best = (part.round() as u64, 1u64);
            let mut best_err = (part - part.round()).abs();
            for d in 2..=max_den {
                let n = (part * d as f64).round();
                let err = (part - n / d as f64).abs();
                if err < best_err - 1e-12 {
                    best_err = err;
                    best = (n as u64, d);
                }
            }
            best
        }
    };
    if has_int && numerator >= denominator {
        whole += 1.0;
        numerator = 0;
    }

    let body = if has_int {
        if numerator == 0 {
            format!("{whole:.0}")
        } else if whole == 0.0 && !show_zero {
            format!("{numerator}/{denominator}")
        } else {
            format!("{whole:.0}{gap}{numerator}/{denominator}")
        }
    } else {
        format!("{numerator}/{denominator}")
    };
    let is_zero = numerator == 0 && whole == 0.0;
    let sign = if prepend_minus && !is_zero { "-" } else { "" };
    Some(format!("{sign}{prefix}{body}{suffix}"))
}

fn insert_thousands_sep(digits: &str, sep: char) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}
