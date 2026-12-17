use chrono::{Duration, NaiveDate};
use jadawel_core::hijri::{self, HijriDate, HijriLang};
use jadawel_core::model::CellValue;
use jadawel_core::numfmt;

#[test]
fn hijri_umm_al_qura_known_dates_and_full_round_trip() {
    let g = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let cases = [
        (
            g(1900, 4, 30),
            HijriDate {
                year: 1318,
                month: 1,
                day: 1,
            },
        ),
        (
            g(2024, 3, 11),
            HijriDate {
                year: 1445,
                month: 9,
                day: 1,
            },
        ),
        (
            g(2025, 3, 1),
            HijriDate {
                year: 1446,
                month: 9,
                day: 1,
            },
        ),
        (
            g(2026, 2, 18),
            HijriDate {
                year: 1447,
                month: 9,
                day: 1,
            },
        ),
        (
            g(2026, 3, 20),
            HijriDate {
                year: 1447,
                month: 10,
                day: 1,
            },
        ),
        (
            g(2026, 12, 13),
            HijriDate {
                year: 1448,
                month: 7,
                day: 4,
            },
        ),
        (
            g(2077, 11, 16),
            HijriDate {
                year: 1500,
                month: 12,
                day: 30,
            },
        ),
    ];
    for (greg, want) in cases {
        assert_eq!(hijri::from_gregorian(greg), Some(want));
        assert_eq!(hijri::to_gregorian(want), Some(greg));
        let serial = hijri::gregorian_to_excel_serial(greg, false);
        assert_eq!(hijri::excel_serial_to_hijri(serial, false), Some(want));
        assert_eq!(hijri::hijri_to_excel_serial(want, false), Some(serial));
    }

    // Round-trip every day in the 183-year Umm al-Qura table (64,850 days)
    let mut cur = g(1900, 4, 30);
    let end = g(2077, 11, 16);
    let mut count = 0usize;
    while cur <= end {
        let h = hijri::from_gregorian(cur).unwrap();
        assert_eq!(hijri::to_gregorian(h), Some(cur));
        cur += Duration::days(1);
        count += 1;
    }
    assert_eq!(count, 64_850);
    assert_eq!(
        hijri::format_long(
            HijriDate {
                year: 1447,
                month: 9,
                day: 1
            },
            HijriLang::Arabic
        ),
        "1 رمضان 1447 هـ"
    );
}

#[test]
fn excel_number_date_currency_percent_arabic_and_hijri_formats() {
    let fmt = |v: f64, code: &str| numfmt::format_value(&CellValue::Number(v), Some(code), false);

    assert_eq!(fmt(1234567.89, "#,##0.00").text, "1,234,567.89");
    assert_eq!(fmt(0.256, "0.0%").text, "25.6%");
    assert_eq!(fmt(1500.0, "$#,##0.00").text, "$1,500.00");
    assert_eq!(fmt(1500.5, "[$ر.س-401] #,##0.00").text, "ر.س 1,500.50");

    // Negative section with [Red] color override
    let neg = fmt(-42.5, "#,##0.00;[Red](#,##0.00)");
    assert_eq!(neg.text, "(42.50)");
    assert!(neg.color.is_some());

    // Gregorian date (46071 = 2026-02-18)
    assert_eq!(fmt(46071.0, "yyyy-mm-dd").text, "2026-02-18");
    assert_eq!(fmt(46071.5, "yyyy-mm-dd hh:mm").text, "2026-02-18 12:00");

    // Hijri dates:
    // - LCID 0x17 and [~hijri] use Umm al-Qura (2026-02-18 = 1 Ramadan 1447)
    // - B2 and LCID 0x06 use Excel's Kuwaiti tabular algorithm (may differ by ±1 day from Umm al-Qura)
    assert_eq!(fmt(46071.0, "[$-170401]d mmmm yyyy").text, "1 رمضان 1447");
    assert_eq!(fmt(46071.0, "[$-2170401]dd/mm/yyyy").text, "٠١/٠٩/١٤٤٧");
    assert_eq!(fmt(46071.0, "[~hijri]d mmmm yyyy").text, "1 Ramadan 1447");
    let b2 = fmt(46071.0, "B2yyyy/mm/dd").text;
    let kuwaiti = fmt(46071.0, "[$-060401]yyyy/mm/dd").text;
    assert_eq!(
        b2, kuwaiti,
        "B2 and LCID 0x06 should both use Kuwaiti tabular"
    );
    assert!(
        b2.starts_with("1447/"),
        "expected Hijri year 1447, got {b2}"
    );
    // Kuwaiti tabular round-trips cleanly
    let d_tab =
        hijri::from_gregorian_tabular(NaiveDate::from_ymd_opt(2026, 2, 18).unwrap()).unwrap();
    assert_eq!(
        hijri::to_gregorian_tabular(d_tab),
        NaiveDate::from_ymd_opt(2026, 2, 18)
    );
}
