//! Pure-Rust Hijri calendar conversions (Umm al-Qura and Kuwaiti/Islamic tabular)
//! plus Excel 1900/1904 serial date/time utilities.
//!
//! Umm al-Qura conversion is ported from Bareed (`src/hijri.rs`, Hamza Labs Core)
//! with attribution. Uses the official KACST / ICU / .NET Umm al-Qura
//! month-length table covering Hijri years 1318–1500 AH (Gregorian 1900-04-30
//! through 2077-11-16).
//!
//! Kuwaiti / Islamic tabular conversion implements the standard 30-year
//! arithmetic cycle used by Microsoft Excel's `B2` prefix and LCID calendar
//! `0x06`, while LCID calendar `0x17` and Jadawel's `HIJRI.*` functions use
//! Umm al-Qura.

use chrono::{Datelike, Duration, NaiveDate};

/// First Hijri year in `MONTH_MASKS` (1 Muharram 1318 AH = 1900-04-30 CE).
pub const MIN_HIJRI_YEAR: i32 = 1318;
/// Last Hijri year in `MONTH_MASKS` (30 Dhu al-Hijjah 1500 AH = 2077-11-16 CE).
pub const MAX_HIJRI_YEAR: i32 = 1500;

/// Gregorian date corresponding to 1 Muharram 1318 AH (`1900-04-30`).
fn epoch_gregorian() -> NaiveDate {
    NaiveDate::from_ymd_opt(1900, 4, 30).expect("valid Umm al-Qura epoch")
}

/// 183 Umm al-Qura year month-length bitmasks for 1318 AH ..= 1500 AH.
/// Bit `i` (0..12) = 1 means month `i + 1` has 30 days, 0 means 29 days.
const MONTH_MASKS: [u16; 183] = [
    0x2EA, 0x6E9, 0xED2, 0xEA4, 0xD4A, 0xA96, 0x536, 0xAB5, 0xDAA, 0xBA4, 0xB49, 0xA93, 0x52B,
    0xA57, 0x4B6, 0xAB5, 0x5AA, 0xD55, 0xD2A, 0xA56, 0x4AE, 0x95D, 0x2EC, 0x6D5, 0x6AA, 0x555,
    0x4AB, 0x95B, 0x2BA, 0x575, 0xBB2, 0x764, 0x749, 0x655, 0x2AB, 0x55B, 0xADA, 0x6D4, 0xEC9,
    0xD92, 0xD25, 0xA4D, 0x2AD, 0x56D, 0xB6A, 0xB52, 0xAA5, 0xA4B, 0x497, 0x937, 0x2B6, 0x575,
    0xD6A, 0xD52, 0xA96, 0x92D, 0x25D, 0x4DD, 0xADA, 0x5D4, 0xDA9, 0xD52, 0xAAA, 0x4D6, 0x9B6,
    0x374, 0x769, 0x752, 0x6A5, 0x54B, 0xAAB, 0x55A, 0xAD5, 0xDD2, 0xDA4, 0xD49, 0xA95, 0x52D,
    0xA5D, 0x55A, 0xAD5, 0x6AA, 0x695, 0x52B, 0xA57, 0x4AE, 0x976, 0x56C, 0xB55, 0xAAA, 0xA55,
    0x4AD, 0x95D, 0x2DA, 0x5D9, 0xDB2, 0xBA4, 0xB4A, 0xA55, 0x2B5, 0x575, 0xB6A, 0xBD2, 0xBC4,
    0xB89, 0xA95, 0x52D, 0x5AD, 0xB6A, 0x6D4, 0xDC9, 0xD92, 0xAA6, 0x956, 0x2AE, 0x56D, 0x36A,
    0xB55, 0xAAA, 0x94D, 0x49D, 0x95D, 0x2BA, 0x5B5, 0x5AA, 0xD55, 0xA9A, 0x92E, 0x26E, 0x55D,
    0xADA, 0x6D4, 0x6A5, 0x54B, 0xA97, 0x54E, 0xAAE, 0x5AC, 0xBA9, 0xD92, 0xB25, 0x64B, 0xCAB,
    0x55A, 0xB55, 0x6D2, 0xEA5, 0xE4A, 0xA95, 0x52D, 0xAAD, 0x36C, 0x759, 0x6D2, 0x695, 0x52D,
    0xA5B, 0x4BA, 0x9BA, 0x3B4, 0xB69, 0xB52, 0xAA6, 0x4B6, 0x96D, 0x2EC, 0x6D9, 0xEB2, 0xD54,
    0xD2A, 0xA56, 0x4AE, 0x96D, 0xD6A, 0xB54, 0xB29, 0xA93, 0x52B, 0xA57, 0x536, 0xAB5, 0x6AA,
    0xE93,
];

/// A date in the Hijri calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HijriDate {
    pub year: i32,
    /// Month 1..=12 (1 = Muharram, 9 = Ramadan, 12 = Dhu al-Hijjah).
    pub month: u8,
    /// Day of month 1..=30.
    pub day: u8,
}

/// Hijri calendar variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HijriCalendar {
    /// Saudi civil Umm al-Qura calendar (Excel LCID calendar `0x17`, `[~hijri]`, `HIJRI.*`).
    UmmAlQura,
    /// Kuwaiti / Islamic civil tabular calendar (Excel `B2` prefix and LCID calendar `0x06`).
    Tabular,
}

/// Language for Hijri month names and suffixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HijriLang {
    Arabic,
    English,
}

/// Days in a given Umm al-Qura `(year, month)` (`month` 1..=12).
pub fn days_in_month(year: i32, month: u8) -> Option<u8> {
    if !(MIN_HIJRI_YEAR..=MAX_HIJRI_YEAR).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let mask = MONTH_MASKS[(year - MIN_HIJRI_YEAR) as usize];
    Some(if (mask & (1u16 << (month - 1))) != 0 {
        30
    } else {
        29
    })
}

/// Total days in an Umm al-Qura year (354 or 355).
pub fn days_in_year(year: i32) -> Option<u32> {
    if !(MIN_HIJRI_YEAR..=MAX_HIJRI_YEAR).contains(&year) {
        return None;
    }
    let mask = MONTH_MASKS[(year - MIN_HIJRI_YEAR) as usize];
    Some(12 * 29 + mask.count_ones())
}

/// Converts a Gregorian `NaiveDate` to an Umm al-Qura `HijriDate`.
/// Returns `None` outside 1900-04-30 ..= 2077-11-16.
pub fn from_gregorian(date: NaiveDate) -> Option<HijriDate> {
    let mut rem = (date - epoch_gregorian()).num_days();
    if rem < 0 {
        return None;
    }
    for (idx, &mask) in MONTH_MASKS.iter().enumerate() {
        let year_days = (12 * 29 + mask.count_ones()) as i64;
        if rem < year_days {
            let year = MIN_HIJRI_YEAR + idx as i32;
            for m in 1u8..=12 {
                let mdays = if (mask & (1u16 << (m - 1))) != 0 {
                    30
                } else {
                    29
                };
                if rem < mdays {
                    return Some(HijriDate {
                        year,
                        month: m,
                        day: (rem + 1) as u8,
                    });
                }
                rem -= mdays;
            }
        }
        rem -= year_days;
    }
    None
}

/// Converts an Umm al-Qura `HijriDate` back to a Gregorian `NaiveDate`.
pub fn to_gregorian(hijri: HijriDate) -> Option<NaiveDate> {
    let mdays = days_in_month(hijri.year, hijri.month)?;
    if hijri.day == 0 || hijri.day > mdays {
        return None;
    }
    let mut offset: i64 = 0;
    for y in MIN_HIJRI_YEAR..hijri.year {
        offset += days_in_year(y)? as i64;
    }
    let mask = MONTH_MASKS[(hijri.year - MIN_HIJRI_YEAR) as usize];
    for m in 1u8..hijri.month {
        offset += if (mask & (1u16 << (m - 1))) != 0 {
            30
        } else {
            29
        };
    }
    offset += (hijri.day - 1) as i64;
    Some(epoch_gregorian() + Duration::try_days(offset)?)
}

/// Converts a Gregorian date to Julian Day Number (integer astronomical JDN at noon).
fn gregorian_to_jdn(y: i32, m: i32, d: i32) -> i64 {
    let y = y as i64;
    let m = m as i64;
    let d = d as i64;
    let a = (14 - m) / 12;
    let y2 = y + 4800 - a;
    let m2 = m + 12 * a - 3;
    d + (153 * m2 + 2) / 5 + 365 * y2 + y2 / 4 - y2 / 100 + y2 / 400 - 32045
}

fn jdn_to_gregorian(jdn: i64) -> Option<NaiveDate> {
    let a = jdn + 32044;
    let b = (4 * a + 3) / 146097;
    let c = a - (146097 * b) / 4;
    let d = (4 * c + 3) / 1461;
    let e = c - (1461 * d) / 4;
    let m = (5 * e + 2) / 153;
    let day = (e - (153 * m + 2) / 5 + 1) as u32;
    let month = (m + 3 - 12 * (m / 10)) as u32;
    let year = (100 * b + d - 4800 + m / 10) as i32;
    NaiveDate::from_ymd_opt(year, month, day)
}

/// Converts a Gregorian `NaiveDate` to a Kuwaiti / Islamic tabular (civil)
/// `HijriDate` matching Microsoft Excel's `B2` / LCID calendar `0x06` algorithm.
///
/// Epoch: 1 Muharram 1 AH = JDN 1948440 (622-07-16 CE Julian, civil epoch).
pub fn from_gregorian_tabular(date: NaiveDate) -> Option<HijriDate> {
    let jdn = gregorian_to_jdn(date.year(), date.month() as i32, date.day() as i32);
    let mut l = jdn - 1_948_440 + 10_632;
    if l < 0 {
        return None;
    }
    let n = (l - 1) / 10_631;
    l = l - 10_631 * n + 354;
    let j = ((10_985 - l) / 5_316) * ((50 * l) / 17_719) + (l / 5_670) * ((43 * l) / 15_238);
    l = l - ((30 - j) / 15) * ((17_719 * j) / 50) - (j / 16) * ((15_238 * j) / 43) + 29;
    let month = ((24 * l) / 709) as u8;
    let day = (l - (709 * month as i64) / 24) as u8;
    let year = (30 * n + j - 30) as i32;
    if !(1..=12).contains(&month) || !(1..=30).contains(&day) {
        return None;
    }
    Some(HijriDate { year, month, day })
}

/// Converts a Kuwaiti / Islamic tabular (civil) `HijriDate` back to Gregorian.
pub fn to_gregorian_tabular(h: HijriDate) -> Option<NaiveDate> {
    if h.year < 1 || !(1..=12).contains(&h.month) || !(1..=30).contains(&h.day) {
        return None;
    }
    let y = h.year as i64;
    let m = h.month as i64;
    let d = h.day as i64;
    let jdn = (11 * y + 3) / 30 + 354 * y + 30 * m - (m - 1) / 2 + d + 1_948_440 - 385;
    jdn_to_gregorian(jdn)
}

/// Converts a Gregorian `NaiveDate` to a `HijriDate` using the requested calendar variant.
pub fn from_gregorian_with_calendar(date: NaiveDate, cal: HijriCalendar) -> Option<HijriDate> {
    match cal {
        HijriCalendar::UmmAlQura => from_gregorian(date),
        HijriCalendar::Tabular => from_gregorian_tabular(date),
    }
}

/// Converts an Excel serial date into `(year, month, day)` honoring Excel's
/// Lotus 1-2-3 1900 leap-year bug (serial `60` => `(1900, 2, 29)` in the 1900
/// date system).
pub fn excel_serial_to_date_parts(serial: f64, date_1904: bool) -> Option<(i32, u32, u32)> {
    if !serial.is_finite() || serial < 0.0 || serial > 2_958_465.0 {
        return None;
    }
    let whole_days = serial.floor() as i64;
    if !date_1904 && whole_days == 60 {
        return Some((1900, 2, 29));
    }
    let d = excel_serial_to_gregorian(serial, date_1904)?;
    Some((d.year(), d.month(), d.day()))
}

/// Converts an Excel serial date number to a Gregorian `NaiveDate`.
///
/// Supports both the standard 1900 date system and the 1904 Mac date system.
/// Note: For serial `60` (`1900-02-29`, which does not exist in `NaiveDate`),
/// callers displaying formatted dates should use [`excel_serial_to_date_parts`].
pub fn excel_serial_to_gregorian(serial: f64, date_1904: bool) -> Option<NaiveDate> {
    if !serial.is_finite() || serial < 0.0 || serial > 2_958_465.0 {
        return None;
    }
    let whole_days = serial.floor() as i64;
    if date_1904 {
        let base = NaiveDate::from_ymd_opt(1904, 1, 1)?;
        base.checked_add_signed(Duration::days(whole_days))
    } else {
        if whole_days == 0 {
            return NaiveDate::from_ymd_opt(1900, 1, 1);
        }
        let adjusted = if whole_days < 60 {
            whole_days
        } else {
            whole_days - 1
        };
        let base = NaiveDate::from_ymd_opt(1899, 12, 31)?;
        base.checked_add_signed(Duration::days(adjusted))
    }
}

/// Converts a Gregorian `NaiveDate` to an Excel serial date number.
pub fn gregorian_to_excel_serial(date: NaiveDate, date_1904: bool) -> f64 {
    if date_1904 {
        let base = NaiveDate::from_ymd_opt(1904, 1, 1).expect("valid 1904 epoch");
        (date - base).num_days() as f64
    } else {
        let base = NaiveDate::from_ymd_opt(1899, 12, 31).expect("valid 1900 epoch");
        let days = (date - base).num_days();
        let adjusted = if days >= 60 { days + 1 } else { days };
        adjusted as f64
    }
}

/// The serial number that Excel's `DATE` gives for any three numbers: months and days
/// that are too many or too few count on into other years. `None` before the first day
/// of the workbook and after the year 9999.
pub fn serial_of_parts(year: f64, month: f64, day: f64, date_1904: bool) -> Option<f64> {
    let year = year.trunc();
    if !(0.0..10_000.0).contains(&year) {
        return None;
    }
    let year = if year < 1900.0 { year + 1900.0 } else { year };
    let months = year * 12.0 + month.trunc() - 1.0;
    // A little more than the years there are, for days that lead back into them.
    if !(0.0..11_000.0 * 12.0).contains(&months) {
        return None;
    }
    let months = months as u32;
    let first = NaiveDate::from_ymd_opt((months / 12) as i32, months % 12 + 1, 1)?;
    // Counted as a serial number, for 29 February 1900 is a day in Excel.
    let serial = gregorian_to_excel_serial(first, date_1904) + day.trunc() - 1.0;
    let last = NaiveDate::from_ymd_opt(9999, 12, 31)?;
    (0.0..=gregorian_to_excel_serial(last, date_1904))
        .contains(&serial)
        .then_some(serial)
}

/// Parses an ISO-8601 date or date-time string (`YYYY-MM-DD`,
/// `YYYY-MM-DDTHH:MM`, `YYYY-MM-DDTHH:MM:SS[.fff][Z|±HH:MM]`) into an Excel
/// serial number honoring `date_1904` and fractional time-of-day.
pub fn parse_iso_datetime_to_serial(iso: &str, date_1904: bool) -> Option<f64> {
    let trimmed = iso.trim();
    let (date_str, time_opt) = match trimmed.split_once('T').or_else(|| trimmed.split_once(' ')) {
        Some((d, t)) => (d, Some(t)),
        None => (trimmed, None),
    };
    let day_serial = if date_str == "1900-02-29" && !date_1904 {
        // Only Excel has this day.
        60.0
    } else {
        let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").ok()?;
        gregorian_to_excel_serial(date, date_1904)
    };

    let frac = if let Some(t_raw) = time_opt {
        // Strip trailing 'Z' or timezone offset (+/-HH:MM) after time portion.
        let t_clean = t_raw.trim_end_matches('Z').trim_end_matches('z');
        let t_clean = match t_clean.find(['+', '-']) {
            Some(pos) => &t_clean[..pos],
            None => t_clean,
        };
        let mut parts = t_clean.split(':');
        let h: f64 = parts.next()?.parse().ok()?;
        let m: f64 = parts.next().unwrap_or("0").parse().ok()?;
        let s: f64 = parts.next().unwrap_or("0").parse().ok()?;
        if !(0.0..24.0).contains(&h) || !(0.0..60.0).contains(&m) || !(0.0..60.0).contains(&s) {
            return None;
        }
        (h * 3600.0 + m * 60.0 + s) / 86_400.0
    } else {
        0.0
    };

    Some(day_serial + frac)
}

/// Converts an Excel serial date directly to an Umm al-Qura `HijriDate`.
pub fn excel_serial_to_hijri(serial: f64, date_1904: bool) -> Option<HijriDate> {
    let g = excel_serial_to_gregorian(serial, date_1904)?;
    from_gregorian(g)
}

/// Converts an Umm al-Qura `HijriDate` directly to an Excel serial date.
pub fn hijri_to_excel_serial(hijri: HijriDate, date_1904: bool) -> Option<f64> {
    let g = to_gregorian(hijri)?;
    Some(gregorian_to_excel_serial(g, date_1904))
}

const AR_MONTHS: [&str; 12] = [
    "محرم",
    "صفر",
    "ربيع الأول",
    "ربيع الآخر",
    "جمادى الأولى",
    "جمادى الآخرة",
    "رجب",
    "شعبان",
    "رمضان",
    "شوال",
    "ذو القعدة",
    "ذو الحجة",
];

const EN_MONTHS_SHORT: [&str; 12] = [
    "Muh", "Saf", "Rab I", "Rab II", "Jum I", "Jum II", "Raj", "Sha", "Ram", "Shaw", "Dhu Q",
    "Dhu H",
];

const EN_MONTHS_FULL: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabi' al-Awwal",
    "Rabi' al-Thani",
    "Jumada al-Ula",
    "Jumada al-Akhirah",
    "Rajab",
    "Sha'ban",
    "Ramadan",
    "Shawwal",
    "Dhu al-Qa'dah",
    "Dhu al-Hijjah",
];

/// Localized short Hijri month name.
pub fn month_short(month: u8, lang: HijriLang) -> &'static str {
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        HijriLang::Arabic => AR_MONTHS[idx],
        HijriLang::English => EN_MONTHS_SHORT[idx],
    }
}

/// Localized full Hijri month name.
pub fn month_full(month: u8, lang: HijriLang) -> &'static str {
    let idx = month.saturating_sub(1).min(11) as usize;
    match lang {
        HijriLang::Arabic => AR_MONTHS[idx],
        HijriLang::English => EN_MONTHS_FULL[idx],
    }
}

/// Formats a Hijri date in full form (e.g., `"1 رمضان 1447 هـ"` or `"1 Ramadan 1447 AH"`).
pub fn format_long(h: HijriDate, lang: HijriLang) -> String {
    match lang {
        HijriLang::Arabic => format!("{} {} {} هـ", h.day, month_full(h.month, lang), h.year),
        HijriLang::English => format!("{} {} {} AH", h.day, month_full(h.month, lang), h.year),
    }
}

/// Formats a Hijri date in ISO-like numeric form `YYYY/MM/DD`.
pub fn format_numeric(h: HijriDate) -> String {
    format!("{:04}/{:02}/{:02}", h.year, h.month, h.day)
}

/// Converts ASCII digits `'0'..='9'` in a string into Eastern Arabic-Indic digits `'٠'..='٩'`.
pub fn to_arabic_indic_digits(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0x0660 + (c as u32 - '0' as u32)).unwrap_or(c),
            other => other,
        })
        .collect()
}
