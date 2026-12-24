// SPDX-License-Identifier: MPL-2.0
//! How this computer writes dates and numbers, so that `31/12/2025` typed in a cell means
//! what it means in the other programs here.
use std::sync::OnceLock;

use jadawel_core::typing::{DateOrder, DateStyle, Region};

static REGION: OnceLock<Region> = OnceLock::new();

/// Read numbers and dates as they are written in the region of this computer. Without it,
/// only dates that are the same everywhere are read.
pub fn use_computer_region() {
    let _ = REGION.set(of_computer());
}

/// Read numbers and dates as in this region.
pub fn use_region(region: Region) {
    let _ = REGION.set(region);
}

pub(crate) fn region() -> Region {
    REGION.get().copied().unwrap_or_default()
}

#[cfg(windows)]
fn of_computer() -> Region {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let settings = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Control Panel\International");
    let value = |name: &str| -> Option<String> { settings.as_ref().ok()?.get_value(name).ok() };
    let style = value("sShortDate").and_then(|pattern| DateStyle::from_pattern(&pattern));
    let calendar = value("iCalendarType").unwrap_or_default();
    Region {
        dates: style.and_then(|style| match calendar.trim() {
            // Our calendar, by its names in other languages too.
            "" | "1" | "2" | "9" | "10" | "11" | "12" => Some(style),
            // The Hijri years are far from ours, unless they have only two digits.
            "6" | "23" => Some(DateStyle {
                has_short_years: false,
                ..style
            }),
            // Others have years that could be ours.
            _ => None,
        }),
        has_decimal_comma: value("sDecimal").is_some_and(|sign| sign == ","),
    }
}

#[cfg(target_os = "macos")]
fn of_computer() -> Region {
    use objc2_foundation::{ns_string, NSDateFormatter, NSLocale};
    let locale = NSLocale::currentLocale();
    let pattern = NSDateFormatter::dateFormatFromTemplate_options_locale(
        ns_string!("yyyyMMdd"),
        0,
        Some(&locale),
    );
    let style = pattern.and_then(|pattern| DateStyle::from_pattern(&pattern.to_string()));
    let own = of_locale(&locale.localeIdentifier().to_string());
    Region {
        dates: style
            .or(own.dates)
            .filter(|_| own.dates.is_some())
            .map(|style| DateStyle {
                has_short_years: own.dates.is_some_and(|own| own.has_short_years),
                ..style
            }),
        ..own
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn of_computer() -> Region {
    let named = |names: [&str; 3]| {
        let mut names = names.iter().filter_map(|name| std::env::var(name).ok());
        names.find(|name| !name.is_empty()).unwrap_or_default()
    };
    Region {
        has_decimal_comma: of_locale(&named(["LC_ALL", "LC_NUMERIC", "LANG"])).has_decimal_comma,
        ..of_locale(&named(["LC_ALL", "LC_TIME", "LANG"]))
    }
}

/// The region of a locale such as `ar_EG.UTF-8`.
#[cfg_attr(windows, allow(dead_code))]
fn of_locale(name: &str) -> Region {
    let name = name.split(['.', '@']).next().unwrap_or_default();
    let (language, country) = match name.split_once(['_', '-']) {
        Some((language, rest)) => {
            let country = rest.rsplit(['_', '-']).next().unwrap_or(rest);
            (language, country)
        }
        None => (name, ""),
    };
    // Without a country, English does not say which part comes first.
    if country.is_empty() || language.eq_ignore_ascii_case("c") {
        return Region::default();
    }
    let (order, separator) = match (language, country) {
        (_, "US" | "PH") => (DateOrder::MonthFirst, '/'),
        ("en", "CA") | ("sv", "SE") | ("lt", _) => (DateOrder::YearFirst, '-'),
        ("zh" | "ja" | "ko" | "hu" | "mn" | "eu", _) => (DateOrder::YearFirst, '/'),
        ("de" | "ru" | "pl" | "cs" | "sk" | "fi" | "nb" | "nn" | "no" | "da" | "tr" | "uk", _) => {
            (DateOrder::DayFirst, '.')
        }
        ("nl", "NL") => (DateOrder::DayFirst, '-'),
        _ => (DateOrder::DayFirst, '/'),
    };
    let has_own_calendar = matches!(country, "TH" | "IR" | "AF" | "TW" | "ET" | "NP");
    let has_point = matches!(
        language,
        "en" | "ar" | "zh" | "ja" | "ko" | "th" | "he" | "hi" | "ur" | "fa" | "bn" | "ms" | "fil"
    );
    Region {
        dates: (!has_own_calendar).then_some(DateStyle {
            order,
            separator,
            has_short_years: country != "SA",
        }),
        has_decimal_comma: !has_point && !matches!(country, "US" | "MX" | "CH"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_say_which_part_of_a_date_comes_first() {
        let order = |name: &str| of_locale(name).dates.map(|style| style.order);
        for (name, wanted) in [
            ("ar_EG.UTF-8", Some(DateOrder::DayFirst)),
            ("ar_SA", Some(DateOrder::DayFirst)),
            ("en_GB.UTF-8", Some(DateOrder::DayFirst)),
            ("en_US.UTF-8", Some(DateOrder::MonthFirst)),
            ("zh-Hans-CN", Some(DateOrder::YearFirst)),
            ("th_TH", None),
            ("C.UTF-8", None),
            ("POSIX", None),
            ("", None),
        ] {
            assert_eq!(order(name), wanted, "{name}");
        }
        assert!(of_locale("de_DE.UTF-8").has_decimal_comma);
        assert!(!of_locale("ar_EG").has_decimal_comma);
        // Whatever this computer says can be read.
        of_computer();
    }
}
