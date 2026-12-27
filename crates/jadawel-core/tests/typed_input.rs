// SPDX-License-Identifier: MPL-2.0
//! What becomes of numbers, dates and times that somebody types in a cell.
use jadawel_core::table::TableCreateOptions;
use jadawel_core::typing::{DateStyle, Region};
use jadawel_core::{CellValue, EditSession, MetricTextMeasurer, StylePatch};

fn region(pattern: &str) -> Region {
    Region {
        dates: DateStyle::from_pattern(pattern),
        has_decimal_comma: Some(false),
        thousands: None,
    }
}

fn book(pattern: &str) -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_region(region(pattern));
    s
}

fn value(s: &EditSession) -> CellValue {
    let cell = s.workbook().sheets[0].get_cell(0, 0);
    cell.map(|cell| cell.value.clone()).unwrap_or_default()
}

fn format(s: &EditSession) -> String {
    let style = s.workbook().sheets[0].get_cell(0, 0).unwrap().style_id;
    let code = s.workbook().format_code_for(style);
    code.unwrap_or("General").to_owned()
}

/// Type in an empty cell: what it shows then.
fn shown(s: &mut EditSession, text: &str) -> String {
    s.set_cell_input(0, 0, 0, text).unwrap();
    let shown = s.workbook().sheets[0].formatted_cell_text(0, 0, s.workbook());
    // Taking it back also takes back the format.
    let after = (value(s), format(s));
    assert!(s.undo());
    assert!(s.workbook().sheets[0].get_cell(0, 0).is_none());
    assert!(s.redo());
    assert_eq!((value(s), format(s)), after);
    shown.to_string()
}

fn draft(s: &EditSession) -> String {
    let cell = s.workbook().sheets[0].get_cell(0, 0).unwrap();
    s.workbook().input_text(cell)
}

/// 31 December 2025.
const DAY: f64 = 46_022.;

#[test]
fn numbers_with_commas_and_arabic_digits_are_numbers() {
    for (text, number, wanted) in [
        ("1,000", 1000., "1,000"),
        ("-1,234,567", -1_234_567., "-1,234,567"),
        ("1,234.5", 1234.5, "1,234.50"),
        ("٥٠", 50., "50"),
        ("٣٫٥", 3.5, "3.5"),
        ("١٬٠٠٠", 1000., "1,000"),
        ("\u{200f}٥٠ ", 50., "50"),
        ("5%", 0.05, "5%"),
        ("12.5 %", 0.125, "12.50%"),
        ("٥٠٪", 0.5, "50%"),
    ] {
        let mut s = book("dd/MM/yyyy");
        assert_eq!(shown(&mut s, text), wanted, "{text}");
        assert_eq!(value(&s), CellValue::Number(number), "{text}");
    }
    // They count in a sum.
    let mut s = book("dd/MM/yyyy");
    for (row, text) in ["1,000", "٥٠"].iter().enumerate() {
        s.set_cell_input(0, row as u32, 1, text).unwrap();
    }
    s.set_cell_input(0, 0, 0, "=SUM(B1:B2)").unwrap();
    assert_eq!(value(&s), CellValue::Number(1050.));
}

#[test]
fn the_region_says_which_part_of_a_date_comes_first() {
    for (pattern, text, wanted) in [
        ("dd/MM/yyyy", "31/12/2025", "31/12/2025"),
        ("dd/MM/yyyy", "31-12-2025", "31-12-2025"),
        ("dd/MM/yyyy", "٣١/١٢/٢٠٢٥", "31/12/2025"),
        ("dd/MM/yyyy", "31/12/25", "31/12/2025"),
        ("dd.MM.yyyy", "31.12.2025", "31.12.2025"),
        ("M/d/yyyy", "12/31/2025", "12/31/2025"),
        ("yyyy-MM-dd", "25-12-31", "2025-12-31"),
    ] {
        let mut s = book(pattern);
        assert_eq!(shown(&mut s, text), wanted, "{text}");
        assert_eq!(value(&s), CellValue::Number(DAY), "{text}");
    }
    let april = |pattern: &str| {
        let mut s = book(pattern);
        s.set_cell_input(0, 0, 0, "4/5/2026").unwrap();
        value(&s)
    };
    // 4 May and 5 April.
    assert_eq!(april("dd/MM/yyyy"), CellValue::Number(46_146.));
    assert_eq!(april("M/d/yyyy"), CellValue::Number(46_117.));
    assert_eq!(april(""), CellValue::text("4/5/2026"));
}

#[test]
fn dates_that_are_the_same_everywhere_need_no_region() {
    for (text, wanted) in [
        ("2025-12-31", "2025-12-31"),
        ("2025/12/31", "2025/12/31"),
        ("31 Dec 2025", "31 Dec 2025"),
        ("31-dec-25", "31-Dec-2025"),
        ("Dec 31, 2025", "Dec 31, 2025"),
        ("31 December 2025", "31 December 2025"),
        ("31 ديسمبر 2025", "31 ديسمبر 2025"),
        ("٣١ ديسمبر ٢٠٢٥", "31 ديسمبر 2025"),
        ("31 كانون الأول 2025", "31/12/2025"),
    ] {
        let mut s = book("");
        assert_eq!(shown(&mut s, text), wanted, "{text}");
        assert_eq!(value(&s), CellValue::Number(DAY), "{text}");
    }
    let mut s = book("");
    assert_eq!(shown(&mut s, "Dec 2025"), "Dec 2025");
    assert_eq!(value(&s), CellValue::Number(DAY - 30.));
}

#[test]
fn times_are_parts_of_a_day() {
    for (text, number, wanted) in [
        ("12:00", 0.5, "12:00"),
        ("6:00 pm", 0.75, "6:00 PM"),
        ("6 AM", 0.25, "6:00 AM"),
        ("06:00:00", 0.25, "6:00:00"),
        ("30:00", 1.25, "30:00:00"),
        ("31/12/2025 18:00", DAY + 0.75, "31/12/2025 18:00"),
        ("2025-12-31 6:00 pm", DAY + 0.75, "2025-12-31 6:00 PM"),
    ] {
        let mut s = book("dd/MM/yyyy");
        assert_eq!(shown(&mut s, text), wanted, "{text}");
        assert_eq!(value(&s), CellValue::Number(number), "{text}");
    }
}

/// In a cell for times of the day, 30:00 would look like 6:00.
#[test]
fn hours_over_a_day_are_shown_as_hours() {
    for (first, second, wanted) in [
        ("8:30", "30:00", "30:00"),
        ("8:30", "30:00:15", "30:00:15"),
        ("8:30:00", "30:00", "30:00:00"),
        ("8:30 pm", "30:00", "30:00"),
        ("8:30", "23:59", "23:59"),
        // It counts hours already, and goes on with that.
        ("30:00", "8:30", "8:30:00"),
        ("30:00", "24:00", "24:00:00"),
        ("31/12/2025", "30:00", "30:00:00"),
    ] {
        let (_, shown, draft) = after("dd/MM/yyyy", first, second);
        assert_eq!(shown, wanted, "{first}, then {second}");
        // Editing it gives the same time again.
        assert_eq!(after("dd/MM/yyyy", first, &draft).1, wanted, "{draft}");
    }
    // Only the format of the number changes, and one undo takes both back.
    let mut s = book("dd/MM/yyyy");
    s.set_cell_input(0, 0, 0, "8:30").unwrap();
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &bold).unwrap();
    s.set_cell_input(0, 0, 0, "30:00").unwrap();
    let style = |s: &EditSession| {
        let wb = s.workbook();
        let style = wb.style(wb.sheets[0].get_cell(0, 0).unwrap().style_id);
        (
            style.font.bold,
            style.num_fmt_code.as_deref().map(str::to_owned),
        )
    };
    assert_eq!(style(&s), (true, Some("[h]:mm".into())));
    assert!(s.undo());
    assert_eq!(style(&s), (true, Some("h:mm".into())));
    // A format that counts in another way is one that somebody chose.
    for code in ["[h]:mm", "[hh]:mm:ss", "[mm]:ss"] {
        let chosen = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            ..Default::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &chosen).unwrap();
        s.set_cell_input(0, 0, 0, "30:00").unwrap();
        assert_eq!(style(&s).1.as_deref(), Some(code));
        assert_eq!(value(&s), CellValue::Number(1.25));
    }
    // The cell can have the same number already, and show it as something else.
    for (code, typed, wanted) in [
        ("h:mm", "30:00", "6:00"),
        ("h:mm:ss", "30:00", "6:00:00"),
        ("[Magenta]h:mm", "30:00", "6:00"),
        ("h:mm", "50%", "50%"),
    ] {
        let mut s = book("dd/MM/yyyy");
        let number = if typed == "50%" { "0.5" } else { "1.25" };
        s.set_cell_input(0, 0, 0, number).unwrap();
        let format = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            ..Default::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &format).unwrap();
        let before = value(&s);
        s.set_cell_input(0, 0, 0, typed).unwrap();
        let shown = s.workbook().sheets[0].formatted_cell_text(0, 0, s.workbook());
        assert_eq!(shown, wanted, "{code}");
        assert_eq!(value(&s), before);
    }
}

#[test]
fn what_is_not_certain_stays_a_text() {
    let mut s = book("dd/MM/yyyy");
    for text in [
        "12/31/2025",
        "30/2/2025",
        "31.12.2025",
        "1/2",
        "1.2.3",
        "1,00",
        "1,5",
        "10,00,000",
        "00123",
        "٠٠١٢٣",
        "01/05/1447",
        "31/12/10000",
        "12:75",
        "25:00 pm",
        "5 م",
        "Room 12",
        "May I 2025",
        "31 Decem 2025",
        "31/12-2025",
        "+20 100 000 0000",
        "2025-12-31-1",
        "5%%",
        "'1,000",
        "'31/12/2025",
    ] {
        s.set_cell_input(0, 0, 0, text).unwrap();
        let text = text.trim_start_matches('\'');
        assert_eq!(value(&s), CellValue::text(text), "{text}");
    }
}

/// `1,500` is one and a half in some regions.
#[test]
fn a_comma_can_stand_before_the_parts_of_one() {
    let with = |has_decimal_comma: Option<bool>, text: &str| {
        let mut s = book("dd/MM/yyyy");
        s.set_region(Region {
            has_decimal_comma,
            ..region("dd/MM/yyyy")
        });
        s.set_cell_input(0, 0, 0, text).unwrap();
        value(&s)
    };
    for (text, number) in [
        ("1,500", 1.5),
        ("-1,500", -1.5),
        ("1,500%", 0.015),
        ("١,٥٠٠", 1.5),
    ] {
        assert_eq!(with(Some(true), text), CellValue::Number(number), "{text}");
        assert_eq!(with(None, text), CellValue::text(text), "{text}");
    }
    for (text, number) in [("1,234,567", 1_234_567.), ("1,234.5", 1234.5)] {
        assert_eq!(with(Some(true), text), CellValue::text(text), "{text}");
        assert_eq!(with(None, text), CellValue::Number(number), "{text}");
    }
    // The Arabic signs are the same everywhere.
    for region in [Some(true), Some(false), None] {
        assert_eq!(with(region, "١٬٥٠٠"), CellValue::Number(1500.));
        assert_eq!(with(region, "١٬٥٠٠٫٥"), CellValue::Number(1500.5));
        assert_eq!(with(region, "1500"), CellValue::Number(1500.));
    }
    // Not a number there, and not a guess.
    for text in ["1.5", "0.25", "1.23", "=\"1.5\""] {
        let value = with(Some(true), text);
        assert_eq!(
            value,
            CellValue::text(text.trim_matches(['=', '"'])),
            "{text}"
        );
    }
    assert_eq!(with(None, "1.5"), CellValue::Number(1.5));
}

/// Type one after the other in the same cell.
fn after(pattern: &str, first: &str, second: &str) -> (CellValue, String, String) {
    let mut s = book(pattern);
    s.set_cell_input(0, 0, 0, first).unwrap();
    s.set_cell_input(0, 0, 0, second).unwrap();
    let shown = s.workbook().sheets[0].formatted_cell_text(0, 0, s.workbook());
    (value(&s), shown.to_string(), draft(&s))
}

#[test]
fn a_date_in_a_cell_with_a_date_is_read_as_in_an_empty_one() {
    let number = CellValue::Number;
    let own = |text: &str| text.to_owned();
    assert_eq!(
        after("dd-MM-yyyy", "31-12-2025", "4-5-26"),
        (number(46_146.), own("04-05-2026"), own("04-05-2026"))
    );
    assert_eq!(
        after("yyyy-MM-dd", "2025-12-30", "25-12-31"),
        (number(DAY), own("2025-12-31"), own("2025-12-31"))
    );
    for text in ["2025-12-31 8-10", "2025-12-31 8", "4-5-6-7"] {
        let left = after("yyyy-MM-dd", "2025-12-30", text);
        assert_eq!(left.0, CellValue::text(text), "{text}");
    }
}

#[test]
fn numbers_in_a_cell_for_percentages_are_percentages() {
    for (text, number, shown, draft) in [
        ("10", 0.1, "10%", "10%"),
        ("0.1", 0.1, "10%", "10%"),
        ("1", 0.01, "1%", "1%"),
        ("-7", -0.07, "-7%", "-7%"),
        ("7%", 0.07, "7%", "7%"),
        ("٢٥", 0.25, "25%", "25%"),
        ("1,000", 10., "1000%", "1000%"),
        ("0", 0., "0%", "0%"),
        ("5.12", 0.0512, "5%", "5.12%"),
        ("0.5%", 0.005, "1%", "0.5%"),
        ("123.456", 1.23456, "123%", "123.456%"),
    ] {
        let wanted = (CellValue::Number(number), shown.into(), draft.into());
        assert_eq!(after("dd/MM/yyyy", "5%", text), wanted, "{text}");
        // Committing it again does not change it.
        assert_eq!(after("dd/MM/yyyy", "5%", draft), wanted, "{draft}");
    }
    // Every number comes back as itself.
    for n in [
        0.07,
        0.29,
        1.1,
        1.005,
        12_345.678_9,
        1e-7,
        3e14,
        1e20,
        1. / 3.,
        2. / 3.,
    ] {
        let mut s = book("dd/MM/yyyy");
        s.set_cell_input(0, 0, 0, &n.to_string()).unwrap();
        let patch = StylePatch {
            num_fmt_code: Some(Some("0.0%".into())),
            ..Default::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        let before = value(&s);
        if before != CellValue::Number(n) {
            continue; // Too many digits for a number that is typed.
        }
        let text = draft(&s);
        s.set_cell_input(0, 0, 0, &text).unwrap();
        assert_eq!(value(&s), before, "{text}");
    }
}

/// `31 Dec 2026` without its first digits would be `Dec 2026`.
#[test]
fn a_column_grows_for_what_is_typed() {
    let mut s = book("dd/MM/yyyy");
    s.set_text_measurer(std::sync::Arc::new(MetricTextMeasurer));
    let width = |s: &EditSession, col: u32| s.workbook().sheets[0].col_width_px(col);
    let usual = width(&s, 0);
    s.set_cell_input(0, 0, 0, "5%").unwrap();
    assert_eq!(width(&s, 0), usual);
    s.set_cell_input(0, 1, 0, "31 Dec 2026").unwrap();
    let wide = width(&s, 0);
    assert!(wide > usual);
    // It can grow again, and it does not shrink.
    s.set_cell_input(0, 2, 0, "31 December 2026 18:00:00")
        .unwrap();
    assert!(width(&s, 0) > wide);
    let widest = width(&s, 0);
    s.set_cell_input(0, 3, 0, "31/12/2026").unwrap();
    assert_eq!(width(&s, 0), widest);
    // It is a part of the edit.
    assert!(s.undo() && s.undo());
    assert_eq!(width(&s, 0), wide);
    assert!(s.undo());
    assert_eq!(width(&s, 0), usual);
    // Texts and widths that somebody chose stay as they are.
    s.set_cell_input(0, 0, 1, "A text that is wider than its column")
        .unwrap();
    assert_eq!(width(&s, 1), usual);
    s.set_col_widths(0, 2..=2, 30.).unwrap();
    s.set_cell_input(0, 0, 2, "31/12/2026").unwrap();
    assert_eq!(width(&s, 2), 30.);
}

#[test]
fn a_date_and_a_time_do_not_keep_the_format_of_the_other() {
    for (first, second, shown) in [
        ("8:30", "31/12/2026", "31/12/2026"),
        ("8:30", "31/12/2026 18:00", "31/12/2026 18:00"),
        ("31/12/2026", "8:30", "8:30"),
        ("31/12/2026", "8:30 pm", "8:30 PM"),
        ("31/12/2026 18:00", "8:30", "8:30"),
        ("5%", "8:30", "8:30"),
        ("31/12/2026", "5%", "5%"),
        // The same kind keeps the format of the cell.
        ("31 Dec 2026", "30/12/2026", "30 Dec 2026"),
        ("8:30 pm", "18:00", "6:00 PM"),
    ] {
        let shows = after("dd/MM/yyyy", first, second).1;
        assert_eq!(shows, shown, "{first}, then {second}");
    }
}

#[test]
fn a_cell_keeps_the_format_that_it_has() {
    let with = |code: &str, text: &str| {
        let mut s = book("dd/MM/yyyy");
        let patch = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            ..Default::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        s.set_cell_input(0, 0, 0, text).unwrap();
        (value(&s), format(&s))
    };
    let number = CellValue::Number;
    let own = |code: &str| code.to_owned();
    assert_eq!(with("0.00", "1,000"), (number(1000.), own("0.00")));
    assert_eq!(
        with("d mmmm yyyy", "31/12/2025"),
        (number(DAY), own("d mmmm yyyy"))
    );
    for code in ["mmm", "mmmm"] {
        assert_eq!(with(code, "31/12/2025"), (number(DAY), own(code)));
    }
    assert_eq!(with("mmm", "18:00"), (number(0.75), own("h:mm")));
    assert_eq!(
        with("mm:ss", "31/12/2025"),
        (number(DAY), own("dd/mm/yyyy"))
    );
    assert_eq!(with("0.00", "31/12/2025"), (number(DAY), own("dd/mm/yyyy")));
    assert_eq!(with("@", "1,000"), (CellValue::text("1,000"), own("@")));
    assert_eq!(
        with("@", "31/12/2025"),
        (CellValue::text("31/12/2025"), own("@"))
    );
}

/// Committing a cell without a change must not change it.
#[test]
fn what_is_shown_while_editing_is_read_as_the_same_value() {
    for pattern in ["dd/MM/yyyy", "M/d/yyyy", "yyyy-MM-dd", "dd.MM.yyyy", ""] {
        let mut s = book(pattern);
        for text in [
            "2026-05-04",
            "2026-05-04 08:07",
            "2026-05-04 23:59:59",
            "08:07",
            "8:07:06 pm",
            "31:10",
            "1,234.5",
            "7%",
            "May 2026",
        ] {
            s.set_cell_input(0, 0, 0, text).unwrap();
            let before = (value(&s), format(&s));
            assert!(matches!(before.0, CellValue::Number(_)), "{text}");
            let typed = draft(&s);
            s.set_cell_input(0, 0, 0, &typed).unwrap();
            assert_eq!(
                (value(&s), format(&s)),
                before,
                "{pattern}: {text}, {typed}"
            );
        }
    }
    let mut s = book("dd/MM/yyyy");
    s.set_cell_input(0, 0, 0, "2026-05-04").unwrap();
    assert_eq!(draft(&s), "04/05/2026");
    s.set_cell_input(0, 0, 0, "8:07 pm").unwrap();
    assert_eq!(draft(&s), "20:07");
}

#[test]
fn sums_of_times_keep_the_hours_and_respect_chosen_formats() {
    for (second, expected) in [
        ("15:00", "[h]:mm"),
        ("15:00:00", "[h]:mm:ss"),
        ("15:00:05", "[h]:mm:ss"),
    ] {
        let mut s = book("");
        s.set_cell_input(0, 0, 1, "1:00").unwrap();
        s.set_cell_input(0, 1, 1, second).unwrap();
        s.set_cell_input(0, 0, 0, "=SUM(B1:B2)").unwrap();
        assert_eq!(format(&s), "General");
        s.set_cell_input(0, 0, 1, "15:00").unwrap();
        assert_eq!(format(&s), expected);
        assert!(s.undo());
        assert_eq!(format(&s), "General");
    }
    for code in ["h:mm", "h:mm:ss", "h:mm AM/PM", "0.00", "General"] {
        let mut s = book("");
        s.set_cell_input(0, 0, 0, "8:00").unwrap();
        let patch = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            ..Default::default()
        };
        s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
        s.set_cell_input(0, 0, 1, "15:00").unwrap();
        if code.starts_with('h') {
            s.set_cell_input(0, 0, 0, "30:00").unwrap();
            assert_eq!(format(&s), code);
        }
        s.set_cell_input(0, 0, 0, "=SUM(B1,B1)").unwrap();
        assert_eq!(value(&s), CellValue::Number(1.25));
        assert_eq!(format(&s), code);
    }
    let mut s = book("");
    s.set_cell_input(0, 0, 1, "15:00").unwrap();
    s.set_cell_input(0, 1, 1, "1").unwrap();
    s.set_cell_input(0, 0, 0, "=SUM(B1:B2)").unwrap();
    assert_eq!(format(&s), "General");
}

/// Day 0 has no date that can be typed, so it is shown as a number.
#[test]
fn the_day_before_the_first_one_stays() {
    for pattern in ["dd/MM/yyyy", ""] {
        for code in ["dd/mm/yyyy", "mmm", "h:mm"] {
            let mut s = book(pattern);
            let patch = StylePatch {
                num_fmt_code: Some(Some(code.into())),
                ..Default::default()
            };
            for number in ["0", "0.5", "1", "59", "60", "61"] {
                s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
                s.set_cell_input(0, 0, 0, number).unwrap();
                let before = value(&s);
                let typed = draft(&s);
                s.set_cell_input(0, 0, 0, &typed).unwrap();
                assert_eq!(value(&s), before, "{code}: {number}, {typed}");
                assert_eq!(format(&s), code, "{number}, {typed}");
            }
        }
    }
}

#[test]
fn a_new_row_of_a_table_is_read_like_the_rows_above() {
    for (code, text, wanted, format) in [
        ("@", "10-11-12", CellValue::text("10-11-12"), "@"),
        ("0%", "10", CellValue::Number(0.1), "0%"),
        ("0.00", "5", CellValue::Number(5.), "0.00"),
        // A new format does not take the rest of the look.
        (
            "General",
            "31-12-2025",
            CellValue::Number(DAY),
            "dd-mm-yyyy",
        ),
        ("h:mm", "31-12-2025", CellValue::Number(DAY), "dd-mm-yyyy"),
        ("General", "5%", CellValue::Number(0.05), "0%"),
    ] {
        let mut s = book("dd-MM-yyyy");
        s.set_cell_input(0, 0, 0, "Head").unwrap();
        s.set_cell_input(0, 1, 0, "x").unwrap();
        let patch = StylePatch {
            num_fmt_code: Some(Some(code.into())),
            bold: Some(true),
            ..Default::default()
        };
        s.set_range_style(0, 1, 0, 1, 0, &patch).unwrap();
        s.create_table(0, 0, 0, 1, 0, TableCreateOptions::default())
            .unwrap();
        s.set_cell_input(0, 2, 0, text).unwrap();
        let book = s.workbook();
        assert_eq!(book.sheets[0].tables[0].range.end_row, 2);
        let cell = book.sheets[0].get_cell(2, 0).unwrap();
        assert_eq!(cell.value, wanted, "{text}");
        assert!(book.style(cell.style_id).font.bold, "{text}");
        assert_eq!(book.format_code_for(cell.style_id), Some(format), "{text}");
        // It is one step.
        assert!(s.undo());
        assert!(s.workbook().sheets[0].get_cell(2, 0).is_none());
        assert_eq!(s.workbook().sheets[0].tables[0].range.end_row, 1);
    }
}

/// A text of an opened file that looks like a number does not become one by itself.
#[test]
fn a_text_that_looks_like_a_number_is_shown_with_an_apostrophe() {
    let s = book("dd/MM/yyyy");
    for text in ["1,000", "٥٠", "31/12/2025", "12:30", "5%"] {
        assert!(s.workbook().text_needs_quote_prefix(text), "{text}");
    }
    for text in ["12/31/2025", "Room 12", "1,5"] {
        assert!(!s.workbook().text_needs_quote_prefix(text), "{text}");
    }
}
