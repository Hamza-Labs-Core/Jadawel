// SPDX-License-Identifier: MPL-2.0
//! Filters with conditions, the largest numbers, averages, dates and colors, and copies of the
//! rows that match conditions in cells.
use chrono::NaiveDate;
use jadawel_core::edit::{
    CONDITION_LENGTH_MESSAGE, CRITERIA_MESSAGE, FILTER_KEPT_MESSAGE, FILTER_NUMBERS_MESSAGE,
    FILTER_TIME_MESSAGE, LIST_MESSAGE, TARGET_MESSAGE,
};
use jadawel_core::filter::{
    is_date, AutoFilter, Condition, DateGroup, FilterCompare, FilterRule, FilterTest, MovingKind,
    MovingRule, TopRule,
};
use jadawel_core::model::{Cell, CellValue, Color, MergedRange};
use jadawel_core::rules::{Compare, Period, ReadyLook, RuleSpec, RuleTest};
use jadawel_core::{
    write_xlsx, CivilDate, EditSession, SecurityLimits, StylePatch, TableAutoFilter,
};
use std::collections::BTreeSet;
use FilterTest as T;
use MovingKind as M;

mod package;
use package::{Package, SALES};

const DATE: u32 = 0;
const CITY: u32 = 1;
const TONS: u32 = 2;

const LIST: [(&str, &str, &str); 5] = [
    ("2026-11-03", "Cairo", "500"),
    ("2026-11-20", "Riyadh", "1500"),
    ("2026-12-05", "Cairo", "2500"),
    ("2025-11-10", "Amman", "800"),
    ("2026-10-30", "cairo north", "1200"),
];

fn all() -> MergedRange {
    MergedRange::clamped(0, 0, 6, 2)
}

/// Orders with their day, city and weight. The last row is blank.
fn orders() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_civil_date(Some(CivilDate::new(2026, 12, 10).unwrap()));
    for (col, title) in (0..).zip(["Date", "City", "Tons"]) {
        s.set_cell_input(0, 0, col, title).unwrap();
    }
    for (row, (day, city, tons)) in (1..).zip(LIST) {
        let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap();
        let serial = jadawel_core::hijri::gregorian_to_excel_serial(day, false);
        for (col, text) in [
            (DATE, serial.to_string().as_str()),
            (CITY, city),
            (TONS, tons),
        ] {
            s.set_cell_input(0, row, col, text).unwrap();
        }
    }
    let format = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, DATE, 5, DATE, &format).unwrap();
    s
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("orders.xlsx"), &SecurityLimits::default()).unwrap()
}

/// The rows under the titles that are shown.
fn shown(s: &EditSession) -> Vec<u32> {
    let sheet = &s.workbook().sheets[0];
    (1..=6).filter(|row| !sheet.is_row_hidden(*row)).collect()
}

fn conditions(s: &EditSession, all: bool, list: &[(FilterTest, &str)]) -> FilterRule {
    let list = list.iter();
    let list = list.map(|(test, text)| Condition::typed(s.workbook(), *test, text).unwrap());
    FilterRule::Conditions {
        list: list.collect(),
        all,
    }
}

fn top(count: f64, percent: bool, smallest: bool) -> FilterRule {
    FilterRule::Top(TopRule {
        count,
        percent,
        smallest,
        limit: None,
    })
}

fn moving(kind: MovingKind) -> FilterRule {
    FilterRule::Moving(MovingRule::new(kind))
}

fn dates(values: &[&str], groups: &[(i32, Option<u32>, Option<u32>)]) -> FilterRule {
    let groups = groups
        .iter()
        .map(|&(year, month, day)| DateGroup { year, month, day });
    FilterRule::Dates {
        values: values.iter().map(|text| text.to_string()).collect(),
        groups: groups.collect(),
    }
}

fn sheet_xml(bytes: &[u8]) -> String {
    use std::io::{Cursor, Read};
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    let mut part = zip.by_name("xl/worksheets/sheet1.xml").unwrap();
    part.read_to_string(&mut xml).unwrap();
    xml
}

#[test]
fn every_rule_shows_its_rows_and_is_the_same_after_a_save() {
    let s = orders();
    let one = |test, text| conditions(&s, true, &[(test, text)]);
    let cases = [
        (TONS, one(T::Greater, "1000"), vec![2, 3, 5]),
        (TONS, one(T::Is, "800"), vec![4]),
        (TONS, one(T::IsNot, "800"), vec![1, 2, 3, 5, 6]),
        (TONS, one(T::LessOrEqual, "800"), vec![1, 4]),
        (DATE, one(T::Greater, "2026-11-15"), vec![2, 3]),
        (CITY, one(T::Is, "cairo"), vec![1, 3]),
        (CITY, one(T::Contains, "AIRO"), vec![1, 3, 5]),
        (CITY, one(T::NotContains, "cairo"), vec![2, 4, 6]),
        (CITY, one(T::Begins, "a"), vec![4]),
        (CITY, one(T::Ends, "h"), vec![2, 5]),
        (CITY, one(T::Is, "?iyadh"), vec![2]),
        (CITY, one(T::Is, ""), vec![6]),
        (CITY, one(T::IsNot, ""), vec![1, 2, 3, 4, 5]),
        (
            TONS,
            conditions(&s, true, &[(T::GreaterOrEqual, "800"), (T::Less, "1500")]),
            vec![4, 5],
        ),
        (
            CITY,
            conditions(&s, false, &[(T::Is, "Amman"), (T::Begins, "R")]),
            vec![2, 4],
        ),
        (TONS, top(2., false, false), vec![2, 3]),
        (TONS, top(2., false, true), vec![1, 4]),
        (TONS, top(40., true, false), vec![2, 3]),
        (TONS, top(1., true, false), vec![3]),
        (TONS, moving(M::AboveAverage), vec![2, 3]),
        (TONS, moving(M::BelowAverage), vec![1, 4, 5]),
        (DATE, moving(M::LastMonth), vec![1, 2]),
        (DATE, moving(M::ThisYear), vec![1, 2, 3, 5]),
        (DATE, moving(M::Month(11)), vec![1, 2, 4]),
        (DATE, moving(M::Quarter(1)), vec![]),
        (DATE, dates(&[], &[(2026, Some(11), None)]), vec![1, 2]),
        (DATE, dates(&[""], &[(2025, None, None)]), vec![4, 6]),
        (DATE, dates(&[], &[(2026, Some(12), Some(5))]), vec![3]),
    ];
    for (col, rule, rows) in cases {
        let mut s = orders();
        s.filter_column(0, all(), col, rule.clone()).unwrap();
        assert_eq!(shown(&s), rows, "{rule:?}");
        let bytes = write_xlsx(s.workbook()).unwrap();
        let mut read = open(&bytes);
        assert_eq!(shown(&read), rows, "{rule:?}");
        let filter = |s: &EditSession| s.workbook().sheets[0].auto_filter.clone();
        assert_eq!(filter(&read), filter(&s));
        assert!(!filter(&read).unwrap().is_preserved());
        // Work on other cells leaves it alone.
        read.set_cell_input(0, 9, 9, "501").unwrap();
        assert_eq!(filter(&read), filter(&s));
        assert!(s.undo());
        assert_eq!(shown(&s), [1, 2, 3, 4, 5, 6]);
        assert!(s.redo());
        assert_eq!(shown(&s), rows, "{rule:?}");
    }
}

#[test]
fn one_condition_from_a_file_stays_as_it_was_written() {
    // Whether one condition is joined with "and" makes no difference.
    let columns = [r#" and="1""#, r#" and="0""#, ""].map(|and| {
        let filter = format!(
            r#"<autoFilter ref="A1:B10"><filterColumn colId="0"><customFilters{and}><customFilter operator="greaterThan" val="5"/></customFilters></filterColumn></autoFilter>"#
        );
        let file = Package::new().after(SALES, "</sheetData>", &filter);
        let mut s = open(&file.bytes());
        let is_kept = |s: &EditSession| {
            let saved = Package::read(&write_xlsx(s.workbook()).unwrap());
            assert!(saved.text(SALES).contains(&filter), "{}", saved.text(SALES));
        };
        is_kept(&s);
        s.set_cell_input(0, 20, 5, "x").unwrap();
        is_kept(&s);
        s.reapply_filter(0).unwrap();
        assert_eq!(shown(&s), [5, 6]);
        is_kept(&s);
        s.workbook().sheets[0].auto_filter.clone().unwrap().columns
    });
    assert_eq!(columns[0], columns[1]);
    assert_eq!(columns[0], columns[2]);

    // A condition that somebody makes has the same form.
    let list = all();
    let made = [false, true].map(|all| {
        let mut s = orders();
        let rule = conditions(&s, all, &[(T::Greater, "5")]);
        s.filter_column(0, list, 0, rule).unwrap();
        s.workbook().sheets[0].auto_filter.clone().unwrap().columns
    });
    assert_eq!(made[0], made[1]);
    assert_eq!(made[0], columns[0]);
}

#[test]
fn rules_are_written_as_excel_does() {
    for (col, rule, xml) in [
        (
            TONS,
            conditions(
                &orders(),
                true,
                &[(T::GreaterOrEqual, "800"), (T::Less, "1500")],
            ),
            r#"<customFilters and="1"><customFilter operator="greaterThanOrEqual" val="800"/><customFilter operator="lessThan" val="1500"/></customFilters>"#,
        ),
        (
            CITY,
            conditions(&orders(), true, &[(T::Contains, "a&b")]),
            r#"<customFilters><customFilter val="*a&amp;b*"/></customFilters>"#,
        ),
        (
            CITY,
            conditions(&orders(), true, &[(T::Is, "")]),
            r#"<filters blank="1"/>"#,
        ),
        (
            CITY,
            conditions(&orders(), true, &[(T::IsNot, "")]),
            r#"<customFilters><customFilter operator="notEqual" val=" "/></customFilters>"#,
        ),
        (
            TONS,
            top(40., true, false),
            r#"<top10 percent="1" val="40" filterVal="1500"/>"#,
        ),
        (
            TONS,
            top(2., false, true),
            r#"<top10 top="0" val="2" filterVal="800"/>"#,
        ),
        (
            TONS,
            moving(M::AboveAverage),
            r#"<dynamicFilter type="aboveAverage" val="1300"/>"#,
        ),
        (
            DATE,
            moving(M::LastMonth),
            r#"<dynamicFilter type="lastMonth" val="46327" maxVal="46357"/>"#,
        ),
        (
            DATE,
            dates(&[""], &[(2026, Some(11), None)]),
            r#"<filters blank="1"><dateGroupItem year="2026" month="11" dateTimeGrouping="month"/></filters>"#,
        ),
    ] {
        let mut s = orders();
        s.filter_column(0, all(), col, rule).unwrap();
        let saved = sheet_xml(&write_xlsx(s.workbook()).unwrap());
        let column = format!(r#"<filterColumn colId="{col}">{xml}</filterColumn>"#);
        assert!(saved.contains(&column), "{column}\n{saved}");
    }
}

#[test]
fn orders_over_a_thousand_from_last_month() {
    let mut s = orders();
    let rule = conditions(&s, true, &[(T::Greater, "1000")]);
    s.filter_column(0, all(), TONS, rule).unwrap();
    s.filter_column(0, all(), DATE, moving(M::LastMonth))
        .unwrap();
    assert_eq!(shown(&s), [2]);
}

#[test]
fn combined_filters_survive_clear_undo_and_reopening() {
    let mut s = orders();
    let cities = conditions(&s, false, &[(T::Is, "Cairo"), (T::Is, "Riyadh")]);
    s.filter_column(0, all(), CITY, cities).unwrap();
    s.filter_column(0, all(), DATE, dates(&[], &[(2026, Some(11), None)]))
        .unwrap();
    assert_eq!(shown(&s), [1, 2]);
    s.filter_column(0, all(), TONS, top(2., false, false))
        .unwrap();
    assert_eq!(shown(&s), [2]);
    let mut read = open(&write_xlsx(s.workbook()).unwrap());
    assert_eq!(shown(&read), [2]);
    read.reapply_filter(0).unwrap();
    assert_eq!(shown(&read), [2]);
    read.clear_filter(0).unwrap();
    assert_eq!(shown(&read), [1, 2, 3, 4, 5, 6]);
    assert!(read.undo());
    assert_eq!(shown(&read), [2]);
    let restored = open(&write_xlsx(read.workbook()).unwrap());
    assert_eq!(
        restored.workbook().sheets[0].auto_filter,
        s.workbook().sheets[0].auto_filter
    );
    assert!(read.redo());
    assert!(read.workbook().sheets[0].auto_filter.is_none());
    assert_eq!(shown(&read), [1, 2, 3, 4, 5, 6]);
}

#[test]
fn reapply_without_numbers_preserves_the_previous_limits_and_history() {
    for rule in [top(2., false, false), moving(M::AboveAverage)] {
        let mut s = orders();
        s.filter_column(0, all(), TONS, rule).unwrap();
        for row in 1..=5 {
            put(&mut s, row, TONS, "pending");
        }
        let before = s.workbook().sheets[0].auto_filter.clone();
        let visible = shown(&s);
        let error = s.reapply_filter(0).unwrap_err();
        assert!(error.to_string().contains(FILTER_NUMBERS_MESSAGE));
        assert_eq!(s.workbook().sheets[0].auto_filter, before);
        assert_eq!(shown(&s), visible);
        assert!(s.undo());
        assert_eq!(text(&s, 5, TONS), "1200");
        s.reapply_filter(0).unwrap();
    }
}

#[test]
fn a_filter_is_applied_again_with_new_numbers_and_on_another_day() {
    let mut s = orders();
    s.filter_column(0, all(), TONS, moving(M::AboveAverage))
        .unwrap();
    s.set_cell_input(0, 3, TONS, "9000").unwrap();
    assert_eq!(shown(&s), [2, 3]);
    s.reapply_filter(0).unwrap();
    assert_eq!(shown(&s), [3]);
    let read = open(&write_xlsx(s.workbook()).unwrap());
    assert_eq!(shown(&read), [3]);
    assert!(s.undo());
    assert_eq!(shown(&s), [2, 3]);

    s.clear_filter(0).unwrap();
    s.filter_column(0, all(), DATE, moving(M::LastMonth))
        .unwrap();
    assert_eq!(shown(&s), [1, 2]);
    s.set_civil_date(Some(CivilDate::new(2026, 11, 1).unwrap()));
    s.reapply_filter(0).unwrap();
    assert_eq!(shown(&s), [5]);
    // Without a filter there is nothing to do.
    s.clear_filter(0).unwrap();
    s.reapply_filter(0).unwrap();
    assert_eq!(shown(&s), [1, 2, 3, 4, 5, 6]);
}

fn paint(s: &mut EditSession, row: u32, fill: Option<Color>, text: Option<Color>) {
    let look = StylePatch {
        fill_color: fill.map(Some),
        text_color: text.map(Some),
        ..Default::default()
    };
    s.set_range_style(0, row, TONS, row, TONS, &look).unwrap();
}

#[test]
fn rows_are_shown_by_the_color_of_a_cell_or_its_text() {
    let (red, blue) = (Color::rgb(200, 0, 0), Color::rgb(0, 0, 200));
    let mut s = orders();
    paint(&mut s, 2, Some(red), None);
    paint(&mut s, 4, Some(red), None);
    paint(&mut s, 5, Some(blue), Some(red));
    let found = s.filter_colors(0, all(), TONS);
    assert_eq!((found.cells, found.texts), (vec![red, blue], vec![red]));
    assert!(!found.has_more);

    let formats = s.workbook().dxf_styles.len();
    s.filter_color(0, all(), TONS, red, false).unwrap();
    assert_eq!(shown(&s), [2, 4]);
    let mut read = open(&write_xlsx(s.workbook()).unwrap());
    assert_eq!(shown(&read), [2, 4]);
    let filter = read.workbook().sheets[0].auto_filter.clone().unwrap();
    let FilterRule::Color(rule) = &filter.columns[&TONS] else {
        panic!("{filter:?}");
    };
    assert_eq!(rule.color(read.workbook()), Some(Some(red)));
    // The file knows the color, so that it can be looked for again.
    read.reapply_filter(0).unwrap();
    assert_eq!(shown(&read), [2, 4]);

    assert!(s.undo());
    assert_eq!(s.workbook().dxf_styles.len(), formats);
    assert_eq!(shown(&s), [1, 2, 3, 4, 5, 6]);
    assert!(s.redo());
    assert_eq!(s.workbook().dxf_styles.len(), formats + 1);
    assert_eq!(s.workbook().dxfs.len(), s.workbook().dxf_styles.len());
    s.clear_filter(0).unwrap();
    s.filter_color(0, all(), TONS, red, true).unwrap();
    assert_eq!(shown(&s), [5]);
    let mut read = open(&write_xlsx(s.workbook()).unwrap());
    read.reapply_filter(0).unwrap();
    assert_eq!(shown(&read), [5]);
    let book = read.workbook();
    let filter = book.sheets[0].auto_filter.as_ref().unwrap();
    let FilterRule::Color(rule) = &filter.columns[&TONS] else {
        panic!("expected a font color filter");
    };
    assert!(rule.font);
    assert_eq!(rule.color(book), Some(Some(red)));
}

#[test]
fn the_color_of_a_formatting_rule_counts() {
    let mut s = orders();
    let spec = RuleSpec {
        test: RuleTest::Compare(Compare::Greater, "1400".into(), String::new()),
        format: ReadyLook::GreenFillDarkText.format(),
        stop: false,
    };
    let green = spec.format.fill_color.unwrap();
    let cells = MergedRange::clamped(1, TONS, 6, TONS);
    s.add_format_rule(0, &[cells], &spec).unwrap();
    assert_eq!(s.filter_colors(0, all(), TONS).cells, [green]);
    s.filter_color(0, all(), TONS, green, false).unwrap();
    assert_eq!(shown(&s), [2, 3]);
}

#[test]
fn what_makes_no_sense_is_refused() {
    let mut s = orders();
    let mut refused = |col, rule| {
        let result = s.filter_column(0, all(), col, rule);
        assert!(s.workbook().sheets[0].auto_filter.is_none());
        result.unwrap_err().to_string()
    };
    for rule in [top(3., false, false), moving(M::AboveAverage)] {
        assert!(refused(CITY, rule).contains(FILTER_NUMBERS_MESSAGE));
    }
    refused(TONS, top(0., false, false));
    refused(TONS, top(101., true, false));
    refused(TONS, top(501., false, false));
    refused(TONS, FilterRule::Values(BTreeSet::new()));
    refused(DATE, dates(&[], &[]));
    let none = FilterRule::Conditions {
        list: Vec::new(),
        all: true,
    };
    refused(TONS, none);

    let mut kept = open(include_bytes!("filters/icon.xlsx"));
    let error = kept.reapply_filter(0).unwrap_err().to_string();
    assert!(error.contains(FILTER_KEPT_MESSAGE), "{error}");
}

#[test]
fn a_condition_is_shown_as_it_was_typed() {
    let s = orders();
    let book = s.workbook();
    for test in FilterTest::ALL {
        for text in ["1500", "Cairo", "2026-11-15"] {
            let is_date = text.contains('-');
            let part = matches!(test, T::Contains | T::NotContains | T::Begins | T::Ends);
            let condition = Condition::typed(book, test, text).unwrap();
            let back = condition.shown(book, is_date && !part);
            assert_eq!(back, (test, text.to_owned()), "{condition:?}");
        }
    }
    // A pattern that is more than one of these stays a pattern.
    let own = Condition {
        compare: FilterCompare::Equal,
        value: "a*b*".into(),
    };
    assert_eq!(own.shown(book, false), (T::Is, "a*b*".to_owned()));
}

fn put(s: &mut EditSession, row: u32, col: u32, text: &str) {
    s.set_cell_input(0, row, col, text).unwrap();
}

fn text(s: &EditSession, row: u32, col: u32) -> String {
    let book = s.workbook();
    book.sheets[0].formatted_cell_text(row, col, book)
}

#[test]
fn rows_that_match_the_conditions_in_cells_are_copied() {
    let mut s = orders();
    put(&mut s, 2, TONS, "=1000+500");
    // Cairo over a thousand, or Amman.
    for (row, col, own) in [
        (0, 4, "city"),
        (0, 5, "Tons"),
        (1, 4, "Cairo"),
        (1, 5, ">1000"),
        (2, 4, r#"="=Amman""#),
    ] {
        put(&mut s, row, col, own);
    }
    let criteria = MergedRange::clamped(0, 4, 2, 5);
    let count = s.copy_matching(0, all(), criteria, (0, 7), false);
    assert_eq!(count.unwrap(), 3);
    let copied = |s: &EditSession, row| [7, 8, 9].map(|col| text(s, row, col));
    assert_eq!(copied(&s, 0), ["Date", "City", "Tons"]);
    assert_eq!(copied(&s, 1), ["2026-12-05", "Cairo", "2500"]);
    assert_eq!(copied(&s, 2), ["2025-11-10", "Amman", "800"]);
    assert_eq!(copied(&s, 3), ["2026-10-30", "cairo north", "1200"]);
    // The cells of the copy are not empty now.
    let error = s.copy_matching(0, all(), criteria, (0, 7), false);
    assert!(error.unwrap_err().to_string().contains(TARGET_MESSAGE));
    assert!(s.undo());
    assert_eq!(copied(&s, 0), ["", "", ""]);

    // Values are copied, not formulas.
    put(&mut s, 1, 4, "Riyadh");
    s.copy_matching(0, all(), criteria, (0, 7), false).unwrap();
    let cell = s.workbook().sheets[0].get_cell(1, 9).unwrap();
    assert_eq!((cell.value.as_f64(), &cell.formula), (Some(1500.), &None));
}

#[test]
fn repeated_rows_are_copied_once_on_request() {
    let mut s = EditSession::new_blank(true);
    for (row, city) in (0..).zip(["المدينة", "عمّان", "الرياض", "عمّان"]) {
        put(&mut s, row, 0, city);
    }
    put(&mut s, 0, 2, "المدينة");
    let list = MergedRange::clamped(0, 0, 3, 0);
    // A row of conditions with nothing in it is true for all rows.
    let criteria = MergedRange::clamped(0, 2, 1, 2);
    let count = s.copy_matching(0, list, criteria, (0, 4), true);
    assert_eq!(count.unwrap(), 2);
    assert_eq!(
        [1, 2, 3].map(|row| text(&s, row, 4)),
        ["عمّان", "الرياض", ""]
    );
    let count = s.copy_matching(0, list, criteria, (0, 6), false);
    assert_eq!(count.unwrap(), 3);
}

#[test]
fn a_copy_says_what_is_missing() {
    let mut s = orders();
    put(&mut s, 0, 4, "Town");
    put(&mut s, 1, 4, "Cairo");
    let range = MergedRange::clamped;
    for (list, criteria, to, message) in [
        (all(), range(0, 4, 1, 4), (0, 7), CRITERIA_MESSAGE),
        (all(), range(0, 1, 0, 1), (0, 7), CRITERIA_MESSAGE),
        (range(0, 0, 0, 2), range(0, 1, 1, 1), (0, 7), LIST_MESSAGE),
        (all(), range(0, 1, 1, 1), (3, 2), TARGET_MESSAGE),
    ] {
        let error = s.copy_matching(0, list, criteria, to, false).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}

/// The filter of a file with ten rows of two numbers.
fn filtered(columns: &str) -> Package {
    let filter = format!(r#"<autoFilter ref="A1:B10">{columns}</autoFilter>"#);
    Package::new().after(SALES, "</sheetData>", &filter)
}

#[test]
fn saved_hidden_data_rows_belong_to_the_active_filter_even_if_they_match() {
    let mut file = filtered(r#"<filterColumn colId="0"><customFilters><customFilter operator="greaterThan" val="5"/></customFilters></filterColumn>"#)
        .replace(SALES, r#"ref="A1:B10""#, r#"ref="A1:B9""#);
    for row in [1, 3, 7, 10] {
        file = file.replace(
            SALES,
            &format!(r#"<row r="{row}">"#),
            &format!(r#"<row r="{row}" hidden="1">"#),
        );
    }
    let mut s = open(&file.bytes());
    let hidden = |s: &EditSession| {
        (1..=10)
            .filter(|r| s.workbook().sheets[0].is_row_hidden(r - 1))
            .collect::<Vec<_>>()
    };
    assert_eq!(hidden(&s), [1, 3, 7, 10]);
    assert_eq!(
        s.workbook().sheets[0].filter_hidden_rows,
        BTreeSet::from([2, 6])
    );
    s.clear_filter(0).unwrap();
    assert_eq!(hidden(&s), [1, 10]);
    assert!(s.undo());
    assert_eq!(hidden(&s), [1, 3, 7, 10]);
    s.reapply_filter(0).unwrap();
    assert_eq!(hidden(&s), [1, 2, 3, 4, 5, 10]);
    assert!(s.undo());
    assert_eq!(hidden(&s), [1, 3, 7, 10]);
    assert!(s.redo());
    s.clear_filter(0).unwrap();
    assert_eq!(hidden(&s), [1, 10]);
}

#[test]
fn undoing_a_changed_rule_recalculates_subtotal_with_the_saved_hidden_rows() {
    let file = filtered(r#"<filterColumn colId="0"><customFilters><customFilter operator="greaterThan" val="5"/></customFilters></filterColumn>"#)
        .replace(SALES, r#"<row r="7">"#, r#"<row r="7" hidden="1">"#)
        .after(SALES, r#"<c r="B1"><v>10</v></c>"#, r#"<c r="C1"><f>SUBTOTAL(9,B2:B10)</f><v>470</v></c>"#);
    let mut s = open(&file.bytes());
    let subtotal = |s: &EditSession| {
        s.workbook().sheets[0]
            .get_cell(0, 2)
            .unwrap()
            .value
            .as_f64()
    };
    let rule = conditions(&s, true, &[(T::Greater, "8")]);
    s.filter_column(0, MergedRange::clamped(0, 0, 9, 1), 0, rule)
        .unwrap();
    assert_eq!(subtotal(&s), Some(190.));
    assert!(s.undo());
    // The saved file hid only row 7, even though 7 passes the original rule.
    assert_eq!(
        s.workbook().sheets[0].filter_hidden_rows,
        BTreeSet::from([6])
    );
    assert_eq!(subtotal(&s), Some(470.));
    assert!(s.redo());
    assert_eq!(subtotal(&s), Some(190.));
    assert!(s.undo());
    s.clear_filter(0).unwrap();
    assert_eq!(subtotal(&s), Some(540.));
}

#[test]
fn saved_table_conditions_release_matching_rows_and_keep_button_and_sort_metadata() {
    let mut s = orders();
    s.create_table(0, 0, 0, 5, 2, Default::default()).unwrap();
    let mut book = s.workbook().clone();
    let sheet = &mut book.sheets[0];
    let table = &mut sheet.tables[0];
    let inner = r#"<filterColumn colId="1" hiddenButton="1"><customFilters><customFilter operator="greaterThan" val="B"/></customFilters></filterColumn><sortState ref="A2:C6"><sortCondition ref="B2:B6"/></sortState>"#;
    table.autofilter = Some(TableAutoFilter {
        raw_inner_xml: Some(inner.to_owned()),
        raw_element_xml: Some(format!(r#"<autoFilter ref="A1:C6">{inner}</autoFilter>"#)),
        ..TableAutoFilter::simple(table.range)
    });
    sheet.rows.entry(1).or_default().hidden = true;
    let mut s = open(&write_xlsx(&book).unwrap());
    assert_eq!(shown(&s), [2, 3, 4, 5, 6]);
    s.reapply_filter(0).unwrap();
    assert_eq!(shown(&s), [1, 2, 3, 5, 6]);
    s.clear_filter(0).unwrap();
    assert_eq!(shown(&s), [1, 2, 3, 4, 5, 6]);
    let read = open(&write_xlsx(s.workbook()).unwrap());
    let filter = read.workbook().sheets[0].tables[0]
        .autofilter
        .as_ref()
        .unwrap();
    assert!(filter.criteria().unwrap().columns.is_empty());
    let xml = filter.raw_inner_xml.as_deref().unwrap();
    assert!(
        xml.contains(r#"hiddenButton="1""#) && xml.contains("sortState"),
        "{xml}"
    );
    assert!(s.undo());
    assert_eq!(shown(&s), [1, 2, 3, 5, 6]);
}

#[test]
fn relational_text_filters_follow_excel_in_english_and_arabic() {
    // Ordered groups from Range.AutoFilter in Excel 16.0 build 20625 (en-US).
    // Set text cells directly so that digit strings stay text.
    let groups: &[&[&str]] = &[
        &["2a"],
        &["9"],
        &["a", "A"],
        &["á"],
        &["aa"],
        &["B", "b"],
        &["z"],
        &["ء"],
        &["آ", "أ", "إ", "ا"],
        &["اب", "إب"],
        &["آدم", "أدم", "إدم", "ادم"],
        &["ب"],
        &["ة"],
        &["ت"],
        &["م", "مـ"],
        &["مَ"],
        &["مُ"],
        &["مِ"],
        &["مّ"],
        &["ما"],
        &["ن"],
        &["ه"],
        &["و"],
        &["ى"],
        &["ي"],
    ];
    let mut book = EditSession::new_blank(false).workbook().clone();
    let mut data = Vec::new();
    for (group, words) in groups.iter().enumerate() {
        for &word in *words {
            let row = data.len() as u32 + 1;
            book.sheets[0].set_cell(
                row,
                0,
                Cell {
                    value: CellValue::text(word),
                    ..Default::default()
                },
            );
            data.push((row, group, word));
        }
    }
    let range = MergedRange::clamped(0, 0, data.len() as u32, 0);
    for (i, &words) in groups.iter().enumerate().skip(2) {
        for test in [T::Greater, T::GreaterOrEqual, T::Less, T::LessOrEqual] {
            let mut s = EditSession::from_workbook(book.clone());
            let rule = conditions(&s, true, &[(test, words[0])]);
            s.filter_column(0, range, 0, rule).unwrap();
            for &(row, group, word) in &data {
                let visible = match test {
                    T::Greater => group > i,
                    T::GreaterOrEqual => group >= i,
                    T::Less => group < i,
                    T::LessOrEqual => group <= i,
                    _ => unreachable!(),
                };
                assert_eq!(
                    !s.workbook().sheets[0].is_row_hidden(row),
                    visible,
                    "{word} {test:?} {}",
                    words[0]
                );
            }
        }
    }
}

#[test]
fn xlsx_custom_filters_compare_marks_and_digits_after_reopening() {
    let mut book = EditSession::new_blank(true).workbook().clone();
    for (row, word) in ["Name", "٢", "محمد", "مُحَمَّد", "محـمد", "ن", "A"]
        .into_iter()
        .enumerate()
    {
        book.sheets[0].set_cell(
            row as u32,
            0,
            Cell {
                value: CellValue::text(word),
                ..Default::default()
            },
        );
    }
    for (test, visible) in [
        (T::Less, vec![1, 3, 6]),
        (T::LessOrEqual, vec![1, 2, 3, 4, 6]),
        (T::Greater, vec![5]),
        (T::GreaterOrEqual, vec![2, 4, 5]),
    ] {
        let mut s = EditSession::from_workbook(book.clone());
        let rule = conditions(&s, true, &[(test, "محمد")]);
        s.filter_column(0, all(), 0, rule).unwrap();
        let mut s = open(&write_xlsx(s.workbook()).unwrap());
        s.reapply_filter(0).unwrap();
        assert_eq!(shown(&s), visible, "{test:?}");
    }
}

#[test]
fn blank_cells_are_known_in_every_form() {
    let rules = ["", " "].map(|blank| {
        let s = open(
            &filtered(&format!(
                r#"<filterColumn colId="0"><customFilters><customFilter operator="notEqual" val="{blank}"/></customFilters></filterColumn>"#
            ))
            .bytes(),
        );
        s.workbook().sheets[0].auto_filter.clone().unwrap().columns
    });
    assert_eq!(rules[0], rules[1]);
    let mut s = orders();
    let rule = conditions(&s, true, &[(T::IsNot, "")]);
    s.filter_column(0, all(), 0, rule).unwrap();
    let made = s.workbook().sheets[0].auto_filter.clone().unwrap();
    assert_eq!(made.columns, rules[0]);
}

#[test]
fn a_changed_rule_leaves_the_arrow_of_its_column_alone() {
    let file = filtered(
        r#"<filterColumn colId="0" hiddenButton="1"><customFilters><customFilter operator="greaterThan" val="5"/></customFilters></filterColumn><filterColumn colId="1" showButton="0"><dynamicFilter type="aboveAverage" val="1"/></filterColumn>"#,
    );
    let mut s = open(&file.bytes());
    let range = MergedRange::clamped(0, 0, 9, 1);
    let rule = conditions(&s, true, &[(T::Greater, "3")]);
    s.filter_column(0, range, 0, rule).unwrap();
    s.reapply_filter(0).unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    let xml = sheet_xml(&saved);
    for part in [
        r#"hiddenButton="1""#,
        r#"val="3""#,
        r#"showButton="0""#,
        r#"val="60""#,
    ] {
        assert_eq!(xml.matches(part).count(), 1, "{part}\n{xml}");
    }
    assert!(!open(&saved).workbook().sheets[0]
        .auto_filter
        .as_ref()
        .unwrap()
        .is_preserved());
}

#[test]
fn a_color_filter_from_excel_is_applied_again() {
    // Excel has the color of the filter where the others have that of the pattern.
    let fill = r#"<patternFill patternType="solid"><fgColor rgb="FFC80000"/><bgColor indexed="64"/></patternFill>"#;
    let border = "<border><left/><right/><top/><bottom/><diagonal/></border>";
    let font = r#"<sz val="11"/><name val="Calibri"/>"#;
    let file = filtered(r#"<filterColumn colId="0"><colorFilter dxfId="0"/></filterColumn>"#)
        .format(SALES, font, fill, border, "")
        .replace(SALES, r#"<c r="A3">"#, r#"<c r="A3" s="1">"#)
        .replace(
            "xl/styles.xml",
            r#"<dxfs count="0"/>"#,
            r#"<dxfs count="1"><dxf><fill><patternFill patternType="solid"><fgColor rgb="FFC80000"/><bgColor rgb="FF000000"/></patternFill></fill></dxf></dxfs>"#,
        );
    let mut s = open(&file.bytes());
    s.reapply_filter(0).unwrap();
    assert_eq!(shown(&s), [2]);
}

#[test]
fn a_color_of_last_month_stays_when_rows_and_columns_move() {
    let mut s = orders();
    let spec = RuleSpec {
        test: RuleTest::Date(Period::LastMonth),
        format: ReadyLook::GreenFillDarkText.format(),
        stop: false,
    };
    let green = spec.format.fill_color.unwrap();
    let cells = MergedRange::clamped(1, DATE, 6, DATE);
    s.add_format_rule(0, &[cells], &spec).unwrap();
    s.filter_color(0, all(), DATE, green, false).unwrap();
    assert_eq!(shown(&s), [1, 2]);
    // The new row is blank and has no color.
    s.insert_rows(0, 2, 1).unwrap();
    assert_eq!(shown(&s), [1, 3]);
    s.delete_rows(0, 1, 1).unwrap();
    assert_eq!(shown(&s), [2]);
    s.insert_cols(0, 0, 1).unwrap();
    assert_eq!(shown(&s), [2]);
    // A hidden row that gets the color appears. This is 5 November 2026.
    put(&mut s, 3, 1, "46331");
    assert_eq!(shown(&s), [2, 3]);
}

#[test]
fn hours_and_minutes_are_not_dates() {
    for code in [
        "[h]:mm",
        "[hh]:mm:ss",
        "[mm]:ss",
        "[s]",
        "h:mm",
        "B2dd/mm/yyyy",
    ] {
        assert!(!is_date(code), "{code}");
    }
    for code in ["mmm", "[$-409]mmmm yyyy", "dd/mm/yyyy h:mm"] {
        assert!(is_date(code), "{code}");
    }
    let mut s = EditSession::new_blank(false);
    let format = StylePatch {
        num_fmt_code: Some(Some("[h]:mm".into())),
        ..Default::default()
    };
    for (row, hours) in (0..).zip([8.25_f64, 25.5, 40.]) {
        put(&mut s, row, 0, &(hours / 24.).to_string());
        s.set_range_style(0, row, 0, row, 0, &format).unwrap();
        let cell = s.workbook().sheets[0].get_cell(row, 0).unwrap();
        assert_eq!(DateGroup::of(s.workbook(), cell), None);
    }
}

#[test]
fn dates_from_1904_have_the_same_periods() {
    for rule in [
        moving(M::LastMonth),
        dates(&[], &[(2026, Some(11), None)]),
        moving(M::Month(12)),
    ] {
        let mut book = orders().workbook().clone();
        book.date_1904 = true;
        for cell in book.sheets[0].cells.iter_mut() {
            let ((row, col), cell) = cell;
            if *row > 0 && *col == DATE {
                let days = cell.value.as_f64().unwrap() - 1462.;
                cell.value = CellValue::Number(days);
            }
        }
        let mut s = EditSession::from_workbook(book);
        s.set_civil_date(Some(CivilDate::new(2026, 12, 10).unwrap()));
        let rows: &[u32] = match rule {
            FilterRule::Moving(ref rule) if rule.kind == M::Month(12) => &[3],
            _ => &[1, 2],
        };
        s.filter_column(0, all(), DATE, rule).unwrap();
        assert_eq!(shown(&s), rows);
        let mut read = open(&write_xlsx(s.workbook()).unwrap());
        assert_eq!(shown(&read), rows);
        read.set_civil_date(Some(CivilDate::new(2026, 12, 10).unwrap()));
        read.reapply_filter(0).unwrap();
        assert_eq!(shown(&read), rows);
    }
}

#[test]
fn a_slow_pattern_changes_nothing() {
    let mut s = EditSession::new_blank(false);
    let long = "a".repeat(32_000);
    let last = 40;
    put(&mut s, 0, 0, "Text");
    for row in 1..=last {
        put(&mut s, row, 0, &long);
    }
    let pattern = format!("*{}?b", "a".repeat(200));
    let list = MergedRange::clamped(0, 0, last, 0);
    let hidden = |s: &EditSession| {
        let sheet = &s.workbook().sheets[0];
        (1..=last).filter(|row| sheet.is_row_hidden(*row)).count()
    };
    // Somebody who applies it gets an answer.
    for test in [T::Is, T::IsNot] {
        let rule = conditions(&s, true, &[(test, &pattern)]);
        let error = s.filter_column(0, list, 0, rule).unwrap_err().to_string();
        assert!(error.contains(FILTER_TIME_MESSAGE), "{error}");
        assert_eq!(hidden(&s), 0);
        assert!(s.workbook().sheets[0].auto_filter.is_none());
    }
    put(&mut s, 0, 2, "Text");
    put(&mut s, 1, 2, &pattern);
    let criteria = MergedRange::clamped(0, 2, 1, 2);
    let error = s.copy_matching(0, list, criteria, (0, 4), false);
    assert!(error.unwrap_err().to_string().contains(FILTER_TIME_MESSAGE));

    // In a file, the rows stay as they were, also after other edits.
    let rule = conditions(&s, true, &[(T::Ends, "b")]);
    s.filter_column(0, list, 0, rule).unwrap();
    assert_eq!(hidden(&s), last as usize);
    let slow = format!(r#"val="{pattern}""#);
    let file = Package::read(&write_xlsx(s.workbook()).unwrap());
    let mut read = open(&file.replace(SALES, r#"val="*b""#, &slow).bytes());
    assert_eq!(hidden(&read), last as usize);
    put(&mut read, 60, 0, "x");
    assert_eq!(hidden(&read), last as usize);
    let error = read.reapply_filter(0).unwrap_err().to_string();
    assert!(error.contains(FILTER_TIME_MESSAGE), "{error}");
    assert_eq!(hidden(&read), last as usize);
}

#[test]
fn a_word_is_found_in_a_quarter_of_a_million_long_texts() {
    use std::io::Write;
    let begun = std::time::Instant::now();
    let last = 250_000;
    let words = ["a needle here", "كلمة إبرة هنا", "nothing"].map(|end| {
        let start = if end == "nothing" {
            "Word "
        } else {
            "نصوص "
        };
        CellValue::text(format!("{}{end}", start.repeat(38)))
    });
    let mut book = EditSession::new_blank(false).workbook().clone();
    for row in 0..=last {
        let cell = Cell {
            value: words[row as usize % 3].clone(),
            ..Default::default()
        };
        book.sheets[0].set_cell(row, 0, cell);
    }
    let mut s = EditSession::from_workbook(book);
    let list = MergedRange::clamped(0, 0, last, 0);
    let rule = conditions(&s, false, &[(T::Contains, "NEEDLE"), (T::Contains, "إبرة")]);
    let start = std::time::Instant::now();
    s.filter_column(0, list, 0, rule).unwrap();
    // Not with eprintln!, which only shows when a test fails.
    let filtered = start.elapsed();
    let whole = begun.elapsed();
    let mut log = std::io::stderr();
    writeln!(
        log,
        "250,000 rows: filtered in {filtered:?}, whole test {whole:?}"
    )
    .unwrap();
    let sheet = &s.workbook().sheets[0];
    for row in [1, 2, 3, last - 2, last - 1, last] {
        assert_eq!(sheet.is_row_hidden(row), row % 3 == 2, "{row}");
    }
}

#[test]
fn a_filter_from_a_file_with_too_many_rows_is_not_applied_in_part() {
    let last = 130_000;
    let over = || {
        let s = orders();
        conditions(&s, true, &[(T::Greater, "10")])
    };
    // The numbers are in the first and the last row, and the last one should be hidden.
    let book = |columns: &[u32], last_cell: u32| {
        let mut book = EditSession::new_blank(false).workbook().clone();
        let sheet = &mut book.sheets[0];
        for (row, number) in [(1, 20.), (last_cell, 5.)] {
            for col in 0..4 {
                let cell = Cell {
                    value: CellValue::Number(number),
                    ..Default::default()
                };
                sheet.set_cell(row, col, cell);
            }
        }
        let mut filter = AutoFilter::new(MergedRange::clamped(0, 0, last, 1));
        filter.columns = columns.iter().map(|col| (*col, over())).collect();
        sheet.auto_filter = Some(filter);
        book
    };
    let is_refused = |s: &mut EditSession| {
        let error = s.reapply_filter(0).unwrap_err().to_string();
        assert!(error.contains(FILTER_TIME_MESSAGE), "{error}");
        assert!(!s.can_undo());
        assert!(!s.workbook().sheets[0].is_row_hidden(last));
    };

    let mut s = EditSession::from_workbook(book(&[0], last));
    s.reapply_filter(0).unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(last));
    let mut s = EditSession::from_workbook(book(&[0, 1], last));
    is_refused(&mut s);
    // Another edit does not care.
    put(&mut s, 1, 0, "30");
    assert!(!s.workbook().sheets[0].is_row_hidden(1));
    // The empty rows at the end of a long filter are no reason to refuse it.
    let mut s = EditSession::from_workbook(book(&[0, 1], 1_000));
    s.reapply_filter(0).unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(1_000));

    // The filter of a table on the same rows needs its part of the work.
    let mut s = EditSession::from_workbook(book(&[0], last));
    s.create_table(0, 0, 2, last, 3, Default::default())
        .unwrap();
    let mut both = s.workbook().clone();
    let table = &mut both.sheets[0].tables[0];
    table.autofilter = Some(TableAutoFilter {
        raw_inner_xml: Some(
            r#"<filterColumn colId="0"><customFilters><customFilter operator="greaterThan" val="10"/></customFilters></filterColumn>"#.into(),
        ),
        ..TableAutoFilter::simple(table.range)
    });
    is_refused(&mut EditSession::from_workbook(both));
}

#[test]
fn a_condition_from_a_file_that_is_too_long_is_not_passed_over() {
    let long = "a".repeat(256);
    let file = filtered(&format!(
        r#"<filterColumn colId="0"><customFilters><customFilter val="{long}"/></customFilters></filterColumn>"#
    ));
    let mut s = open(&file.bytes());
    let before = shown(&s);
    let error = s.reapply_filter(0).unwrap_err().to_string();
    assert!(error.contains(CONDITION_LENGTH_MESSAGE), "{error}");
    assert_eq!((shown(&s), s.can_undo()), (before, false));
    // Another rule for the column takes its place.
    let rule = conditions(&s, true, &[(T::Greater, "3")]);
    s.filter_column(0, MergedRange::clamped(0, 0, 9, 1), 0, rule)
        .unwrap();
}

#[test]
fn a_column_without_an_arrow_does_not_lock_the_filter() {
    let arrow = r#"<filterColumn colId="1" hiddenButton="1"/>"#;
    let file = filtered(&format!(
        r#"<filterColumn colId="0"><customFilters><customFilter operator="greaterThan" val="5"/></customFilters></filterColumn>{arrow}"#
    ));
    let mut s = open(&file.bytes());
    let range = MergedRange::clamped(0, 0, 9, 1);
    let rule = conditions(&s, true, &[(T::Greater, "3")]);
    s.filter_column(0, range, 0, rule).unwrap();
    assert_eq!(shown(&s), [3, 4, 5, 6]);
    let saved = sheet_xml(&write_xlsx(s.workbook()).unwrap());
    assert!(saved.contains(arrow), "{saved}");
    // A rule for that column keeps the arrow away.
    let rule = conditions(&s, true, &[(T::Greater, "50")]);
    s.filter_column(0, range, 1, rule).unwrap();
    assert_eq!(shown(&s), [5, 6]);
    let saved = sheet_xml(&write_xlsx(s.workbook()).unwrap());
    assert_eq!(saved.matches(r#"hiddenButton="1""#).count(), 1, "{saved}");
    assert_eq!(saved.matches("<filterColumn").count(), 2, "{saved}");
}

#[test]
fn a_condition_is_as_long_as_excel_takes_it() {
    let s = orders();
    let typed = |length| Condition::typed(s.workbook(), T::Contains, &"a".repeat(length));
    assert!(typed(253).is_ok());
    let error = typed(254).unwrap_err().to_string();
    assert!(error.contains(CONDITION_LENGTH_MESSAGE), "{error}");
}

#[test]
fn titles_in_a_hidden_row_are_copied_too() {
    let mut s = orders();
    put(&mut s, 0, 4, "City");
    put(&mut s, 1, 4, "Cairo");
    let rule = conditions(&s, true, &[(T::Greater, "1000")]);
    s.filter_column(0, all(), TONS, rule).unwrap();
    s.hide_rows(0, 0..=0).unwrap();
    let criteria = MergedRange::clamped(0, 4, 1, 4);
    let count = s.copy_matching(0, all(), criteria, (10, 0), false);
    assert_eq!(count.unwrap(), 2);
    let cities = [10, 11, 12, 13].map(|row| text(&s, row, CITY));
    assert_eq!(cities, ["City", "Cairo", "cairo north", ""]);
}

#[cfg(all(feature = "logging", not(target_arch = "wasm32")))]
#[test]
fn filter_traces_describe_operations_without_cell_contents() {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);
    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("jadawel_core::filter=debug")
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let mut s = orders();
    let private = "private-customer-name";
    put(&mut s, 1, CITY, private);
    put(&mut s, 0, 4, "City");
    put(&mut s, 1, 4, private);
    let rule = conditions(&s, true, &[(T::Contains, private)]);
    tracing::subscriber::with_default(subscriber, || {
        s.filter_column(0, all(), CITY, rule).unwrap();
        s.reapply_filter(0).unwrap();
        s.clear_filter(0).unwrap();
        let criteria = MergedRange::clamped(0, 4, 1, 4);
        assert_eq!(
            s.copy_matching(0, all(), criteria, (0, 7), true).unwrap(),
            1
        );
    });
    let output = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    for marker in [
        "conditions",
        "reapply filter",
        "clear filter",
        "copy matching rows",
    ] {
        assert!(output.contains(marker), "missing {marker}");
    }
    assert!(!output.contains(private));
    assert!(!output.contains("City"));
}
