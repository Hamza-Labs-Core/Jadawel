// SPDX-License-Identifier: MPL-2.0
//! How this computer writes dates and numbers, so that `31/12/2025` typed in a cell means
//! what it means in the other programs here.
use std::sync::OnceLock;

use jadawel_core::typing::{DateOrder, DateStyle, Region};

static REGION: OnceLock<Region> = OnceLock::new();

/// Read numbers and dates as they are written in the region of this computer. Without it,
/// only dates that are the same everywhere are read.
pub fn use_computer_region() {
    let region = of_computer();
    tracing::debug!(decimal_comma = ?region.has_decimal_comma, grouping_known = region.thousands.is_some(), "read regional number signs");
    let _ = REGION.set(region);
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
        has_decimal_comma: value("sDecimal").and_then(|sign| is_comma(&sign)),
        thousands: value("sThousand").and_then(|sign| one(&sign)),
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
    let name = locale.localeIdentifier().to_string();
    // The name of the locale has the calendar only if somebody chose another one.
    let calendar = locale.calendarIdentifier().to_string();
    Region {
        dates: dates_in(&calendar, &name, style),
        // A language such as Arabic has it in some countries and not in others.
        has_decimal_comma: is_comma(&locale.decimalSeparator().to_string()),
        thousands: one(&locale.groupingSeparator().to_string()),
    }
}

/// How dates are read with this calendar of a Mac. `style` is how the Mac writes them, if
/// that is clear. `None` reads only dates that begin with the year.
#[cfg(any(test, target_os = "macos"))]
fn dates_in(calendar: &str, locale: &str, style: Option<DateStyle>) -> Option<DateStyle> {
    let own = of_locale(locale).dates;
    let has_short_years = match calendar {
        "gregorian" | "iso8601" => own.is_none_or(|own| own.has_short_years),
        // The Hijri years are far from ours, unless they have only two digits.
        _ if calendar == "islamic" || calendar.starts_with("islamic-") => false,
        // Others have years that could be ours.
        _ => return None,
    };
    style.or(own).map(|style| DateStyle {
        has_short_years,
        ..style
    })
}

/// Whether this sign before the parts of one is a comma. `None` if there is no sign.
#[cfg(any(windows, target_os = "macos"))]
fn is_comma(sign: &str) -> Option<bool> {
    let sign = sign.trim();
    (!sign.is_empty()).then_some(sign == ",")
}

/// A sign of one character. A space can be one.
#[cfg(any(test, windows, target_os = "macos", target_os = "linux"))]
fn one(sign: &str) -> Option<char> {
    let mut signs = sign.chars();
    signs.next().filter(|_| signs.next().is_none())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn of_computer() -> Region {
    let named = |names: [&str; 3]| {
        let mut names = names.iter().filter_map(|name| std::env::var(name).ok());
        names.find(|name| !name.is_empty()).unwrap_or_default()
    };
    let numbers = of_locale(&named(["LC_ALL", "LC_NUMERIC", "LANG"]));
    // Read the installed LC_NUMERIC definition, including local overrides,
    // without changing the process-wide C locale.
    #[cfg(target_os = "linux")]
    let numbers = std::process::Command::new("/usr/bin/locale")
        .args(["decimal_point", "thousands_sep"])
        .output()
        .ok()
        .filter(|out| out.status.success() && out.stderr.is_empty())
        .and_then(|out| numeric_signs(numbers, std::str::from_utf8(&out.stdout).ok()?))
        .unwrap_or(numbers);
    Region {
        has_decimal_comma: numbers.has_decimal_comma,
        thousands: numbers.thousands,
        ..of_locale(&named(["LC_ALL", "LC_TIME", "LANG"]))
    }
}

#[cfg(any(test, target_os = "linux"))]
fn numeric_signs(mut region: Region, output: &str) -> Option<Region> {
    let unknown = region.has_decimal_comma.is_none();
    let mut lines = output.split_terminator('\n');
    region.has_decimal_comma = Some(match lines.next()? {
        "," => true,
        "." | "٫" => false,
        _ => return None,
    });
    let grouping = lines.next()?;
    // C/POSIX gives a point and no grouping. Keep ambiguous numbers as text.
    if grouping.is_empty() && region.has_decimal_comma == Some(false) && unknown {
        return None;
    }
    region.thousands = one(grouping);
    Some(region)
}

/// The region of a locale such as `ar_EG.UTF-8`.
#[cfg_attr(windows, allow(dead_code))]
fn of_locale(name: &str) -> Region {
    let (base, keywords) = name.split_once('@').unwrap_or((name, ""));
    let base = base.split('.').next().unwrap_or_default();
    let (name, extensions) = base.split_once("-u-").unwrap_or((base, ""));
    let calendar = keywords
        .split(';')
        .find_map(|pair| pair.strip_prefix("calendar="))
        .or_else(|| {
            let mut parts = extensions.split('-');
            parts.find(|&part| part == "ca")?;
            parts.next()
        });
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
    let dates = DateStyle {
        order,
        separator,
        has_short_years: country != "SA",
    };
    Region {
        dates: match calendar {
            Some("gregorian" | "gregory" | "iso8601") => Some(dates),
            Some(id) if id == "islamic" || id.starts_with("islamic-") => Some(DateStyle {
                has_short_years: false,
                ..dates
            }),
            Some(_) => None,
            None => (!has_own_calendar).then_some(dates),
        },
        has_decimal_comma: has_decimal_comma(language, country),
        thousands: match (language, country) {
            ("de" | "it", "CH") | ("de", "LI") => Some('’'),
            ("pt", "PT") => Some('\u{a0}'),
            (
                "bg" | "cs" | "et" | "fi" | "fr" | "hu" | "lt" | "lv" | "nb" | "nn" | "no" | "pl"
                | "ru" | "sk" | "sv" | "uk",
                _,
            ) => Some('\u{a0}'),
            _ => None,
        },
    }
}

/// Whether `1,5` is one and a half, by the Unicode data of the languages and countries.
/// `None` where it is not sure, or has changed.
fn has_decimal_comma(language: &str, country: &str) -> Option<bool> {
    Some(match (language, country) {
        ("ar", "DZ" | "LY" | "MA" | "TN") => true,
        ("ar", "LB" | "MR") => return None,
        ("ar", _) => false,
        ("en", "AT" | "BE" | "DE" | "DK" | "FI" | "ID" | "NL" | "SE" | "SI") => true,
        (
            "en",
            "AU" | "BW" | "CA" | "CH" | "GB" | "GH" | "HK" | "IE" | "IL" | "IN" | "JM" | "KE"
            | "MT" | "MY" | "NG" | "NZ" | "PH" | "PK" | "SG" | "TZ" | "UG" | "US" | "ZM" | "ZW",
        ) => false,
        ("de" | "it", "CH") | ("de", "LI") => false,
        ("es", "AR" | "BO" | "CL" | "CO" | "CR" | "EC" | "ES" | "PY" | "UY" | "VE") => true,
        ("es", "DO" | "GT" | "HN" | "MX" | "NI" | "PA" | "PE" | "PR" | "SV" | "US") => false,
        (
            "bg" | "ca" | "cs" | "da" | "de" | "el" | "et" | "eu" | "fi" | "fr" | "gl" | "hr"
            | "hu" | "id" | "is" | "it" | "lt" | "lv" | "nb" | "nl" | "nn" | "no" | "pl" | "pt"
            | "ro" | "ru" | "sk" | "sl" | "sr" | "sv" | "tr" | "uk" | "vi",
            _,
        ) => true,
        ("ms", "MY" | "SG") => false,
        ("bn" | "fil" | "he" | "hi" | "ja" | "ko" | "th" | "ur" | "zh", _) => false,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_numeric_signs_override_the_locale_name_only_for_numbers() {
        let original = of_locale("en_US.UTF-8");
        let local = numeric_signs(original, ",\n\u{202f}\n").unwrap();
        assert_eq!(local.dates, original.dates);
        assert_eq!(local.signs().decimal, ',');
        assert_eq!(local.signs().thousands, '\u{a0}');
        let point = numeric_signs(of_locale("ar_MA"), ".\n'\n").unwrap();
        assert_eq!(point.signs().decimal, '.');
        assert_eq!(point.signs().thousands, '\'');
        assert!(numeric_signs(Region::default(), ".\n\n").is_none());
        assert!(numeric_signs(original, ",\n").is_none());
        assert!(numeric_signs(original, "unknown\n.\n").is_none());
    }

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
    }

    #[test]
    fn calendar_tags_override_the_region_without_changing_number_signs() {
        for (calendar, short) in [
            ("buddhist", None),
            ("japanese", None),
            ("islamic-umalqura", Some(false)),
            ("islamic", Some(false)),
            ("gregorian", Some(true)),
        ] {
            for name in [
                format!("en_GB.UTF-8@calendar={calendar}"),
                format!("en-GB-u-ca-{calendar}-nu-latn"),
            ] {
                let region = of_locale(&name);
                assert_eq!(
                    region.dates.map(|style| style.has_short_years),
                    short,
                    "{name}"
                );
                assert_eq!(
                    region.has_decimal_comma,
                    of_locale("en_GB").has_decimal_comma
                );
                let mut session = jadawel_core::EditSession::new_blank(false);
                session.set_region(region);
                for (typed, reads) in [
                    ("31/12/26", short == Some(true)),
                    ("31/12/2569", short.is_some()),
                    ("2026-12-31", true),
                    ("2026/12/31", true),
                ] {
                    session.set_cell_input(0, 0, 0, typed).unwrap();
                    let cell = session.workbook().sheets[0].get_cell(0, 0).unwrap();
                    assert_eq!(
                        matches!(cell.value, jadawel_core::CellValue::Number(_)),
                        reads,
                        "{name} {typed}"
                    );
                }
            }
        }
        assert!(of_locale("th-TH-u-ca-gregory").dates.is_some());
    }

    #[test]
    fn another_calendar_on_a_mac_does_not_give_a_wrong_year() {
        let day_first = DateStyle::from_pattern("dd/MM/y G");
        assert!(day_first.is_some());
        let years = |calendar: &str, locale: &str| {
            dates_in(calendar, locale, day_first).map(|style| style.has_short_years)
        };
        for (calendar, locale, wanted) in [
            ("gregorian", "en_US@calendar=gregorian", Some(true)),
            ("gregorian", "en_GB", Some(true)),
            ("iso8601", "en_GB@calendar=iso8601", Some(true)),
            // Chosen in a country that has its own.
            ("gregorian", "th_TH@calendar=gregorian", Some(true)),
            ("gregorian", "ar_SA@calendar=gregorian", Some(false)),
            ("islamic-umalqura", "ar_SA", Some(false)),
            (
                "islamic-umalqura",
                "en_US@calendar=islamic-umalqura",
                Some(false),
            ),
            ("islamic", "en_US@calendar=islamic", Some(false)),
            ("buddhist", "en_US@calendar=buddhist", None),
            ("buddhist", "th_TH", None),
            ("japanese", "ja_JP@calendar=japanese", None),
            ("persian", "fa_IR", None),
            ("", "en_US", None),
        ] {
            assert_eq!(years(calendar, locale), wanted, "{calendar}, {locale}");
        }
        // Without a clear pattern, the country says which part comes first.
        let own = dates_in("gregorian", "en_US", None);
        assert_eq!(own.map(|style| style.order), Some(DateOrder::MonthFirst));
        assert_eq!(dates_in("gregorian", "th_TH", None), None);
    }

    #[test]
    fn locales_say_whether_a_comma_stands_before_the_parts_of_one() {
        for (names, wanted) in [
            (
                "ar_MA ar_DZ ar_TN ar_LY en_DE en_NL en_AT en_ID fr_CH fr_FR.UTF-8 de_DE@euro \
                 pt_BR es_ES tr_TR",
                Some(true),
            ),
            (
                "ar_EG ar_SA ar_AE en_US.UTF-8 en_GB de_CH it_CH es_MX he_IL zh-Hans-CN",
                Some(false),
            ),
            // Not sure, or not a region at all.
            ("ar_LB en_FR en_ZA xx_YY de C.UTF-8 POSIX", None),
        ] {
            for name in names.split_whitespace() {
                assert_eq!(of_locale(name).has_decimal_comma, wanted, "{name}");
            }
        }
        assert_eq!(of_locale("").has_decimal_comma, None);
        assert_eq!(Region::default().has_decimal_comma, None);
        let shown = |name: &str| {
            let signs = of_locale(name).signs();
            (signs.decimal, signs.thousands)
        };
        assert_eq!(shown("de_DE.UTF-8"), (',', '.'));
        assert_eq!(shown("fr_FR.UTF-8"), (',', '\u{a0}'));
        assert_eq!(shown("ar_MA"), (',', '.'));
        assert_eq!(shown("de_CH"), ('.', '’'));
        assert_eq!(shown("ar_EG"), ('.', ','));
        assert_eq!(shown("en_US"), ('.', ','));
        // Whatever this computer says can be read.
        of_computer();
    }
}
