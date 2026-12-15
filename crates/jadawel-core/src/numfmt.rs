//! Excel / SpreadsheetML number, date, currency, percentage, Arabic locale, and
//! Umm al-Qura Hijri date formatting.

use chrono::{Datelike, NaiveDate, Weekday};

use crate::hijri::{self, HijriLang};
use crate::model::{CellValue, Color};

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

/// Formats a floating-point number using Excel's `General` rules.
pub fn format_general_number(v: f64) -> String {
    if !v.is_finite() {
        return "#NUM!".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let abs = v.abs();
    if abs >= 1e11 || (abs > 0.0 && abs < 1e-4) {
        let s = format!("{v:.5E}");
        return s.replace("E", "E+");
    }
    if (v.fract()).abs() < 1e-12 && abs < 1e15 {
        return format!("{}", v.round() as i64);
    }
    // Trim trailing floating-point noise (e.g. 0.1 + 0.2 = 0.30000000000000004).
    let s = format!("{v:.10}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formats a `CellValue` according to an optional Excel format code string.
pub fn format_value(value: &CellValue, format_code: Option<&str>, date_1904: bool) -> FormattedCell {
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
            let plain: String = runs.iter().map(|r| r.text.as_str()).collect();
            format_text_section(&plain, code)
        }
        CellValue::Number(n) => format_number(*n, code, date_1904),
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

fn format_text_section(text: &str, code: &str) -> FormattedCell {
    let sections = split_sections(code);
    if sections.len() >= 4 {
        let (sec, color, _, _) = extract_brackets(sections[3]);
        if sec.contains('@') {
            return FormattedCell {
                text: sec.replace('@', text).replace('"', ""),
                color,
            };
        }
    }
    FormattedCell {
        text: text.to_string(),
        color: None,
    }
}

#[derive(Debug, Default)]
struct LocaleHints {
    hijri: bool,
    arabic_digits: bool,
    arabic_lang: bool,
    currency_symbol: Option<String>,
}

/// Extracts `[Red]`, `[$-...]`, `[$ر.س-401]`, `[~hijri]`, etc.
fn extract_brackets(section: &str) -> (String, Option<Color>, LocaleHints, bool) {
    let mut out = String::with_capacity(section.len());
    let mut color = None;
    let mut hints = LocaleHints::default();
    let mut is_elapsed_hour = false;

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
                } else if lower == "~hijri" || lower == "hijri" {
                    hints.hijri = true;
                } else if let Some(c) = parse_bracket_color(&lower) {
                    color = Some(c);
                } else if let Some(rest) = inner.strip_prefix('$') {
                    // Format: [$<currency>-<lcid_hex>]
                    let (sym, lcid) = match rest.split_once('-') {
                        Some((s, l)) => (s, l),
                        None => (rest, ""),
                    };
                    if !sym.is_empty() {
                        hints.currency_symbol = Some(sym.to_string());
                        if crate::text::is_rtl_text(sym) {
                            hints.arabic_lang = true;
                        }
                        // Preserve currency symbol at the bracket's position as a quoted literal.
                        out.push('"');
                        out.push_str(sym);
                        out.push('"');
                    }
                    let lcid_upper = lcid.to_ascii_uppercase();
                    if is_arabic_lcid(&lcid_upper) {
                        hints.arabic_lang = true;
                    }
                    // Excel LCID calendar nibble: 0x06xxxxxx or 0x01xxxxxx or 0x2060401 = Hijri.
                    // Native-digit flag: 0x2000000 / 0x2060401 / 0x3000000.
                    if lcid_upper.len() >= 6 {
                        if let Ok(code_num) = u32::from_str_radix(&lcid_upper, 16) {
                            let cal_id = (code_num >> 16) & 0xFF;
                            let num_shape = (code_num >> 24) & 0xFF;
                            if cal_id == 0x06 || cal_id == 0x17 || cal_id == 0x01 {
                                hints.hijri = true;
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

    (out, color, hints, is_elapsed_hour)
}

fn is_arabic_lcid(lcid_upper: &str) -> bool {
    let tail = if lcid_upper.len() >= 4 {
        &lcid_upper[lcid_upper.len() - 4..]
    } else {
        lcid_upper
    };
    matches!(
        tail,
        "0401" | "401"
            | "0801" | "801"
            | "0C01" | "C01"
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

fn format_number(value: f64, code: &str, date_1904: bool) -> FormattedCell {
    if !value.is_finite() {
        return FormattedCell {
            text: "#NUM!".to_string(),
            color: Some(Color::rgb(185, 28, 28)),
        };
    }
    if code.is_empty() || code.eq_ignore_ascii_case("General") {
        return FormattedCell {
            text: format_general_number(value),
            color: None,
        };
    }

    let sections = split_sections(code);
    let (chosen_sec, auto_negative_sign) = if value < 0.0 {
        if sections.len() >= 2 {
            (sections[1], false)
        } else {
            (sections[0], true)
        }
    } else if value == 0.0 && sections.len() >= 3 {
        (sections[2], false)
    } else {
        (sections[0], false)
    };

    let (clean, color, mut hints, is_elapsed_hour) = extract_brackets(chosen_sec);

    // Excel's `B2` prefix marks Hijri calendar formatting (e.g. `B2dd/mm/yyyy`).
    let clean_trimmed = clean.trim();
    let effective_fmt = if let Some(rest) = clean_trimmed
        .strip_prefix("B2")
        .or_else(|| clean_trimmed.strip_prefix("b2"))
    {
        hints.hijri = true;
        rest
    } else if let Some(rest) = clean_trimmed
        .strip_prefix("B1")
        .or_else(|| clean_trimmed.strip_prefix("b1"))
    {
        rest
    } else {
        clean_trimmed
    };

    if effective_fmt.eq_ignore_ascii_case("General") || effective_fmt.is_empty() {
        let mut t = format_general_number(if auto_negative_sign { value } else { value.abs() });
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
    let mut text = format_numeric_pattern(num_val, effective_fmt, auto_negative_sign && value < 0.0);
    if hints.arabic_digits {
        text = hijri::to_arabic_indic_digits(&text);
    }
    FormattedCell { text, color }
}

/// Checks if a format pattern contains date/time tokens outside quoted literals.
pub fn is_date_time_format(pattern: &str) -> bool {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut has_date_token = false;
    let mut has_num_token = false;

    for ch in pattern.chars() {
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
    "الإثنين",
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
    let Some(greg) = hijri::excel_serial_to_gregorian(serial, date_1904) else {
        return "####".to_string();
    };
    let hijri_date = if hints.hijri {
        hijri::from_gregorian(greg)
    } else {
        None
    };

    let (year, month, day) = if let Some(h) = hijri_date {
        (h.year, h.month as u32, h.day as u32)
    } else {
        (greg.year(), greg.month(), greg.day())
    };

    let frac = serial.fract().abs();
    let total_secs = (frac * 86_400.0).round() as u32;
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

        // Check AM/PM literal
        let rest: String = chars[i..].iter().collect();
        let rest_lower = rest.to_ascii_lowercase();
        if rest_lower.starts_with("am/pm") {
            let suffix = if hints.arabic_lang {
                if hours_24 < 12 { "ص" } else { "م" }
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
            // Look ahead for `:s` to distinguish minutes from months.
            let next_is_sec = {
                let mut k = i + count;
                while k < chars.len() && chars[k] == ':' {
                    k += 1;
                }
                k < chars.len() && chars[k].to_ascii_lowercase() == 's'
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
                    if prev_was_hour || next_is_sec {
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
                    let wd = weekday_index(greg);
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

fn format_numeric_pattern(raw_val: f64, pattern: &str, prepend_minus: bool) -> String {
    // Parse prefix literals, numeric core, and suffix literals.
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut core = String::new();
    let mut seen_digit_token = false;
    let mut in_quotes = false;
    let mut escaped = false;
    let mut is_percent = false;
    let mut is_scientific = false;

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
            // Skip alignment/fill control + following character.
            if ch == '_' && seen_digit_token {
                // Usually trailing `_)`, leave cleanly empty for crisp display.
            }
            i += 2;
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
            i += 2;
            while i < chars.len() && matches!(chars[i], '0' | '#') {
                i += 1;
            }
            continue;
        }
        if seen_digit_token {
            suffix.push(ch);
        } else {
            prefix.push(ch);
        }
        i += 1;
    }

    let scaled = if is_percent {
        raw_val * 100.0
    } else {
        raw_val
    };
    let mag = scaled.abs();

    let (int_pat, frac_pat) = match core.split_once('.') {
        Some((a, b)) => (a, b),
        None => (core.as_str(), ""),
    };

    // Trailing commas after the integer part scale down by 1000 each.
    let trailing_commas = int_pat.chars().rev().take_while(|&c| c == ',').count();
    let mag = if trailing_commas > 0 {
        mag / 1000f64.powi(trailing_commas as i32)
    } else {
        mag
    };
    let int_pat_clean = &int_pat[..int_pat.len() - trailing_commas];
    let use_grouping = int_pat_clean.contains(',');

    let min_int_digits = int_pat_clean.chars().filter(|&c| c == '0').count();
    let max_frac_digits = frac_pat.chars().filter(|&c| matches!(c, '0' | '#' | '?')).count();
    let min_frac_digits = frac_pat.chars().filter(|&c| c == '0').count();

    let formatted_num = if is_scientific {
        format!("{mag:.prec$E}", prec = max_frac_digits.max(1))
    } else {
        let rounded = format!("{mag:.prec$}", prec = max_frac_digits);
        let (int_part, frac_part) = match rounded.split_once('.') {
            Some((a, b)) => (a, b),
            None => (rounded.as_str(), ""),
        };

        let mut int_str = if int_part == "0" && min_int_digits == 0 && !frac_part.is_empty() {
            String::new()
        } else {
            int_part.to_string()
        };
        while int_str.len() < min_int_digits {
            int_str.insert(0, '0');
        }
        if use_grouping && int_str.len() > 3 {
            int_str = insert_thousands_sep(&int_str, ',');
        }

        let mut frac_str = frac_part.to_string();
        while frac_str.len() > min_frac_digits && frac_str.ends_with('0') {
            frac_str.pop();
        }

        if frac_str.is_empty() {
            if int_str.is_empty() {
                "0".to_string()
            } else {
                int_str
            }
        } else {
            format!("{int_str}.{frac_str}")
        }
    };

    let sign = if prepend_minus { "-" } else { "" };
    format!("{sign}{prefix}{formatted_num}{suffix}")
}

fn insert_thousands_sep(digits: &str, sep: char) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}
