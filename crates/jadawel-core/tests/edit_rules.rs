// SPDX-License-Identifier: MPL-2.0
//! Formatting rules that somebody adds, changes, orders and removes: what they do on the
//! screen, and what the file then has.
use jadawel_core::losses::losses_on_save;
use jadawel_core::model::{Color, MergedRange};
use jadawel_core::rules::*;
use jadawel_core::table::DxfStyle;
use jadawel_core::typing::Region;
use jadawel_core::{
    read_rule_areas, rule_areas_text, write_xlsx, EditSession, ExcelKind, SourceFormat, Workbook,
};

mod package;
use package::{Package, ARABIC, MAIN, SALES};

fn open(package: &Package) -> EditSession {
    EditSession::open(&package.bytes(), Some("a.xlsx"), &Default::default()).unwrap()
}

/// A is 1 to 10 and B is 10 to 100.
fn book() -> EditSession {
    let mut s = open(&Package::new());
    s.set_region(with_point());
    s
}

/// Where a comma stands between thousands.
fn with_point() -> Region {
    Region {
        has_decimal_comma: Some(false),
        ..Default::default()
    }
}

fn with_rules(rules: &str) -> EditSession {
    open(&Package::new().after(SALES, "</sheetData>", rules))
}

fn areas(text: &str) -> Vec<MergedRange> {
    read_rule_areas(text).unwrap()
}

fn red() -> DxfStyle {
    ReadyLook::RedFillDarkText.format()
}

fn spec(test: RuleTest) -> RuleSpec {
    let format = match test.has_format() {
        true => red(),
        false => DxfStyle::default(),
    };
    RuleSpec {
        test,
        format,
        stop: false,
    }
}

#[test]
fn comparisons_keep_both_xml_forms_and_one_editable_rule_each() {
    let mut s = book();
    s.set_cell_input(0, 0, 0, "-5").unwrap();
    let ink = Color::rgb(12, 34, 56);
    let mut test = RuleTest::bar(Color::rgb(8, 90, 20));
    let RuleTest::Bar {
        axis,
        negative,
        fades,
        ..
    } = &mut test
    else {
        unreachable!()
    };
    *axis = Axis::Middle;
    *negative = ink;
    *fades = true;
    add(&mut s, "A1:A10", test);
    add(&mut s, "B1:B10", RuleTest::icons("3Stars"));
    add(
        &mut s,
        "C1:C10",
        RuleTest::Scale(vec![
            (Limit::Lowest, ink),
            (Limit::Number("=$B$1".into()), Color::rgb(255, 255, 255)),
        ]),
    );
    assert!(s.undo() && s.redo());
    let (mut read, package) = again("comparisons", &s);
    let xml = package.text(SALES);
    for kind in ["dataBar", "iconSet", "colorScale"] {
        assert!(xml.contains(&format!("<{kind}")) && xml.contains(&format!("<x14:{kind}")));
    }
    assert!(xml.contains(r#"iconSet="3Stars""#));
    assert!(xml.contains(r#"<cfvo type="formula" val="$B$1"/>"#));
    assert!(xml.contains(r#"<x14:cfvo type="formula"><xm:f>$B$1</xm:f>"#));
    assert_eq!(told(&read), told(&s));
    assert_eq!(told(&read).len(), 3);
    let bar = look(&mut read, 1, 0).bar.unwrap();
    assert_eq!((bar.from, bar.to, bar.color), (0.5, 0.25, ink));
    assert_eq!(bar.axis.unwrap().0, 0.5);
    assert_eq!(look(&mut read, 10, 1).icon.unwrap().shape, Shape::Star(2));
}

fn greater(than: &str) -> RuleTest {
    RuleTest::Compare(Compare::Greater, than.into(), String::new())
}

fn add(s: &mut EditSession, cells: &str, test: RuleTest) {
    s.add_format_rule(0, &areas(cells), &spec(test)).unwrap();
}

fn look(s: &mut EditSession, row: u32, col: u32) -> Look {
    let rules = s.rules(0);
    let look = rules.and_then(|rules| rules.look(s.workbook(), (row - 1, col)));
    look.map(|look| (*look).clone()).unwrap_or_default()
}

/// The rows of a column that have a fill.
fn filled(s: &mut EditSession, col: u32) -> Vec<u32> {
    let has_fill = |row: &u32| look(s, *row, col).format.fill_color.is_some();
    (1..=12).filter(has_fill).collect()
}

/// Save, check the file, and open it again.
fn again(name: &str, s: &EditSession) -> (EditSession, Package) {
    again_from(&Package::new(), name, s)
}

/// The same for a session that opened another file.
fn again_from(before: &Package, name: &str, s: &EditSession) -> (EditSession, Package) {
    assert!(losses_on_save(s.workbook()).is_empty(), "{name}");
    let bytes = jadawel_core::write_excel(s.workbook(), ExcelKind::Xlsx).unwrap();
    if let Some(folder) = std::env::var_os("JADAWEL_KEEP_DIR") {
        let folder = std::path::PathBuf::from(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join(format!("rules-{name}.before.xlsx")),
            before.bytes(),
        )
        .unwrap();
        std::fs::write(folder.join(format!("rules-{name}.after.xlsx")), &bytes).unwrap();
    }
    let package = Package::read(&bytes);
    (open(&package), package)
}

/// The rules without their numbers.
fn told(s: &EditSession) -> Vec<(RuleSpec, String)> {
    let rules = s.format_rules(0).into_iter();
    rules
        .map(|rule| (rule.spec, rule_areas_text(&rule.areas)))
        .collect()
}

fn message(result: jadawel_core::Result<()>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn every_kind_of_rule_can_be_added_and_read_again() {
    let mut s = book();
    let mut tests = vec![
        RuleTest::Compare(Compare::Between, "3".into(), "=$B$1".into()),
        greater("text"),
        greater("'5"),
        greater("=A2+1"),
        RuleTest::Formula("=AND($A1>2,$B1<90)".into()),
        RuleTest::Same(true),
        RuleTest::Same(false),
        RuleTest::Top {
            rank: 10,
            is_percent: true,
            is_bottom: true,
        },
        RuleTest::Top {
            rank: 3,
            is_percent: false,
            is_bottom: false,
        },
        RuleTest::Average {
            is_above: false,
            or_equal: true,
            deviations: 0,
        },
        RuleTest::Average {
            is_above: true,
            or_equal: false,
            deviations: 2,
        },
        RuleTest::scale(&[Color::rgb(248, 105, 107), Color::rgb(99, 190, 123)]),
        RuleTest::Scale(vec![
            (Limit::Number("0".into()), Color::rgb(1, 2, 3)),
            (Limit::Percent("40".into()), Color::rgb(4, 5, 6)),
            (Limit::Number("=$A$9".into()), Color::rgb(7, 8, 9)),
        ]),
        RuleTest::bar(Color::rgb(99, 142, 198)),
        RuleTest::Bar {
            low: Limit::Number("0".into()),
            high: Limit::Percentile("90".into()),
            color: Color::rgb(99, 142, 198),
            fades: true,
            hides_value: true,
            negative: Color::rgb(255, 0, 0),
            axis: Axis::Automatic,
            is_older: false,
        },
        RuleTest::Icons {
            set: "3Flags".into(),
            limits: vec![
                (Limit::Number("4".into()), false),
                (Limit::Percentile("80".into()), true),
            ],
            is_reversed: true,
            hides_value: true,
        },
    ];
    tests.extend(Compare::ALL.map(|c| {
        let two = if c.needs_two() { "8" } else { "" };
        RuleTest::Compare(c, "5".into(), two.into())
    }));
    tests.extend(TextTest::ALL.map(|kind| RuleTest::Text(kind, "a \"b\" & <c>".into())));
    tests.extend(Period::ALL.map(RuleTest::Date));
    tests.extend([true, false].map(RuleTest::Blank));
    tests.extend([true, false].map(RuleTest::Error));
    tests.extend(SETS.map(RuleTest::icons));
    for test in &tests {
        add(&mut s, "A1:A10", test.clone());
    }
    let expected: Vec<_> = tests
        .into_iter()
        .rev()
        .map(|test| (spec(test), "A1:A10".to_owned()))
        .collect();
    assert_eq!(told(&s), expected);
    let (read, package) = again("every-kind", &s);
    assert_eq!(told(&read), expected);
    assert_eq!(
        package.text("xl/styles.xml").matches("<dxf>").count(),
        1,
        "the same format is there once"
    );
}

#[test]
fn a_new_rule_shows_and_can_be_undone() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    assert_eq!(filled(&mut s, 0), [8, 9, 10]);
    assert!(s.is_dirty());
    assert!(s.undo());
    assert!(filled(&mut s, 0).is_empty());
    assert_eq!(s.format_rules(0), []);
    assert!(s.redo());
    assert_eq!(filled(&mut s, 0), [8, 9, 10]);
    let (mut read, package) = again("new", &s);
    assert_eq!(filled(&mut read, 0), [8, 9, 10]);
    assert!(package.text(SALES).contains(
        r#"</sheetData><conditionalFormatting sqref="A1:A10"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>7</formula></cfRule></conditionalFormatting>"#
    ));
    // The other sheet is the one of the file.
    assert_eq!(package.text(ARABIC), Package::new().text(ARABIC));
}

#[test]
fn a_workbook_that_was_never_a_file_keeps_its_rules() {
    let wb = Workbook::new("New", SourceFormat::Xlsx);
    let mut s = EditSession::from_workbook(wb);
    if s.workbook().sheets.is_empty() {
        s.add_sheet("Sheet1", false).unwrap();
    }
    for row in 0..5 {
        s.set_cell_input(0, row, 0, &row.to_string()).unwrap();
    }
    add(&mut s, "A1:A5", greater("2"));
    add(&mut s, "A1:A5", RuleTest::bar(Color::rgb(1, 2, 3)));
    s.insert_rows(0, 0, 1).unwrap();
    assert_eq!(filled(&mut s, 0), [5, 6]);
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut read = open(&Package::read(&bytes));
    assert_eq!(filled(&mut read, 0), [5, 6]);
    assert!(look(&mut read, 6, 0).bar.is_some());
}

#[test]
fn the_newest_rule_comes_first_and_can_be_moved() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    let mut green = spec(greater("8"));
    green.format = ReadyLook::GreenFillDarkText.format();
    s.add_format_rule(0, &areas("A1:A10"), &green).unwrap();
    let fill = |s: &mut EditSession, row| look(s, row, 0).format.fill_color;
    let (red, green) = (red().fill_color, green.format.fill_color);
    assert_eq!([8, 9].map(|row| fill(&mut s, row)), [red, green]);
    let id = s.format_rules(0)[0].id;
    assert!(!s.move_format_rule(0, id, true).unwrap());
    assert!(s.move_format_rule(0, id, false).unwrap());
    assert_eq!([8, 9].map(|row| fill(&mut s, row)), [red, red]);
    let (mut read, _) = again("moved", &s);
    assert_eq!([8, 9].map(|row| fill(&mut read, row)), [red, red]);
}

#[test]
fn a_rule_that_stops_keeps_the_next_ones_away() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("5"));
    let mut stop = spec(greater("8"));
    stop.format = DxfStyle::default();
    stop.stop = true;
    s.add_format_rule(0, &areas("A1:A10"), &stop).unwrap();
    assert_eq!(filled(&mut s, 0), [6, 7, 8]);
    assert_eq!(told(&again("stops", &s).0), told(&s));
}

#[test]
fn a_changed_rule_keeps_its_place_and_its_meaning() {
    let mut s = book();
    add(&mut s, "A1:A10", RuleTest::Formula("=$B1>70".into()));
    add(&mut s, "B1:B10", greater("95"));
    let rule = s.format_rules(0).remove(1);
    // Two rows further down, each cell still looks at its own row.
    s.change_format_rule(0, rule.id, &areas("A3:A9"), &rule.spec)
        .unwrap();
    assert_eq!(filled(&mut s, 0), [8, 9]);
    let rules = s.format_rules(0);
    assert_eq!(rules[1].spec.test, RuleTest::Formula("=$B3>70".into()));
    // Nothing was changed, so there is nothing to undo.
    let id = rules[1].id;
    let before = s.revision();
    s.change_format_rule(0, id, &rules[1].areas, &rules[1].spec)
        .unwrap();
    assert_eq!(s.revision(), before);
    let mut spec = rules[1].spec.clone();
    spec.format.bold = Some(true);
    s.change_format_rule(0, id, &areas("A3:A9"), &spec).unwrap();
    assert_eq!(look(&mut s, 8, 0).format.bold, Some(true));
    assert_eq!(told(&again("changed", &s).0), told(&s));
    // A formula cannot leave the sheet.
    add(&mut s, "D5:D9", greater("=A1"));
    let rule = s.format_rules(0).remove(0);
    let text = message(s.change_format_rule(0, rule.id, &areas("D1:D3"), &rule.spec));
    assert!(text.contains(FORMULA_MESSAGE), "{text}");
}

#[test]
fn cells_can_be_cleared_of_rules() {
    let mut s = book();
    add(&mut s, "A1:A10", RuleTest::Formula("=$B1>30".into()));
    add(&mut s, "B1:B10", RuleTest::bar(Color::rgb(1, 2, 3)));
    assert!(s.clear_format_rules(0, &areas("A1:B5")).unwrap());
    assert_eq!(filled(&mut s, 0), [6, 7, 8, 9, 10]);
    assert_eq!(told(&s)[1].0.test, RuleTest::Formula("=$B6>30".into()));
    assert_eq!(look(&mut s, 5, 1), Look::default());
    assert!(look(&mut s, 6, 1).bar.is_some());
    // In the middle, with something on every side.
    assert!(s.clear_format_rules(0, &areas("A8")).unwrap());
    assert_eq!(filled(&mut s, 0), [6, 7, 9, 10]);
    assert!(!s.clear_format_rules(0, &areas("D1:F9")).unwrap());
    assert_eq!(told(&again("cleared", &s).0), told(&s));
    assert!(s.clear_sheet_format_rules(0).unwrap());
    assert!(!s.clear_sheet_format_rules(0).unwrap());
    assert!(filled(&mut s, 0).is_empty());
    let (_, package) = again("all-cleared", &s);
    let sheet = package.text(SALES);
    assert!(!sheet.contains("conditionalFormatting") && !sheet.contains("extLst"));
    assert!(s.undo() && s.undo() && s.undo());
    assert_eq!(filled(&mut s, 0), [4, 5, 6, 7, 8, 9, 10]);
}

#[test]
fn rules_of_the_file_stay_when_one_is_removed() {
    let kept = r#"<conditionalFormatting sqref="B2:B4"><cfRule type="somethingNew" priority="4" text="a"/></conditionalFormatting>"#;
    let rules = format!(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="top10" priority="3" rank="2"/><cfRule type="expression" priority="9"><formula>A1=1</formula></cfRule></conditionalFormatting>{kept}"#
    );
    let before = Package::new().after(SALES, "</sheetData>", &rules);
    let mut s = open(&before);
    let list = s.format_rules(0);
    assert_eq!(list.len(), 3);
    assert_eq!(list[1].spec.test, RuleTest::Other);
    let text = message(s.change_format_rule(0, list[1].id, &areas("A1"), &spec(greater("1"))));
    assert!(text.contains(OTHER_RULE_MESSAGE), "{text}");
    s.remove_format_rule(0, list[0].id).unwrap();
    let (_, package) = again_from(&before, "one-removed", &s);
    assert!(package.text(SALES).contains(&format!(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="expression" priority="9"><formula>A1=1</formula></cfRule></conditionalFormatting>{kept}"#
    )));
}

#[test]
fn rules_follow_their_cells_after_they_were_changed() {
    let mut s = book();
    add(&mut s, "A1:A10", RuleTest::Formula("=$B1>70".into()));
    s.insert_rows(0, 1, 2).unwrap();
    assert_eq!(filled(&mut s, 0), [10, 11, 12]);
    add(&mut s, "B1:B12", greater("=$A$12"));
    s.delete_rows(0, 0, 1).unwrap();
    s.rename_sheet(0, "Other").unwrap();
    assert_eq!(filled(&mut s, 0), [9, 10, 11]);
    let list = told(&s);
    assert_eq!(list[0].0.test, greater("=$A$11"));
    assert_eq!(list[0].1, "B1:B11");
    let (mut read, _) = again("followed", &s);
    assert_eq!(told(&read), list);
    assert_eq!(filled(&mut read, 0), [9, 10, 11]);
}

#[test]
fn a_copy_of_a_sheet_has_the_changed_rules() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    s.copy_sheet(0, None).unwrap();
    let copies: Vec<usize> = (1..s.workbook().sheets.len())
        .filter(|index| !s.format_rules(*index).is_empty())
        .collect();
    assert_eq!(copies.len(), 1);
    s.clear_sheet_format_rules(0).unwrap();
    assert_eq!(s.format_rules(copies[0]).len(), 1);
    let (read, _) = again("copied", &s);
    assert_eq!(read.format_rules(copies[0]).len(), 1);
    assert_eq!(read.format_rules(0), []);
}

#[test]
fn a_changed_rule_on_a_copy_reads_the_cells_of_the_copy() {
    // Nobody can type the name of a sheet in a rule here, but a file can have it.
    let mut s = with_rules(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="expression" priority="1"><formula>Sales!$B$1&gt;5</formula></cfRule></conditionalFormatting>"#,
    );
    // From now on the sheet has rules of its own.
    add(&mut s, "B1:B10", greater("7"));
    let copy = s.duplicate_sheet(0).unwrap();
    s.insert_rows(copy, 0, 1).unwrap();
    for (sheet, formula) in [(0, "=Sales!$B$1>5"), (copy, "='Sales (2)'!$B$2>5")] {
        let mut tests = s.format_rules(sheet).into_iter().map(|rule| rule.spec.test);
        assert!(tests.any(|test| test == RuleTest::Formula(formula.into())));
    }
    let (read, _) = again("copy-reads-its-own", &s);
    assert_eq!(read.format_rules(copy).len(), 2);
}

#[test]
fn rules_of_pivot_tables_stay_as_they_are() {
    let pivot = r#"<conditionalFormatting pivot="1" sqref="A1:A10"><cfRule type="cellIs" priority="1" operator="greaterThan"><formula>5</formula></cfRule></conditionalFormatting>"#;
    let mut s = with_rules(pivot);
    let id = s.format_rules(0)[0].id;
    for result in [
        s.remove_format_rule(0, id),
        s.change_format_rule(0, id, &areas("A1"), &spec(greater("1"))),
    ] {
        assert!(message(result).contains(PIVOT_MESSAGE));
    }
    assert!(!s.clear_format_rules(0, &areas("A1:A10")).unwrap());
    assert!(!s.clear_sheet_format_rules(0).unwrap());
    // A new rule cannot push it back, so it comes after it.
    add(&mut s, "A1:A10", greater("7"));
    let rules = s.format_rules(0);
    assert!(rules[0].is_pivot && !rules[1].is_pivot);
    let up = s.move_format_rule(0, rules[1].id, true);
    assert!(message(up.map(|_| ())).contains(PIVOT_MESSAGE));
    let bytes = write_xlsx(s.workbook()).unwrap();
    assert!(Package::read(&bytes).text(SALES).contains(pivot));
}

#[test]
fn a_file_with_a_prefix_keeps_it() {
    let package = Package::new();
    let sheet = package.text(SALES).to_owned();
    let prefixed = sheet
        .replace("</", "</x:")
        .replace('<', "<x:")
        .replace("<x:/x:", "</x:")
        .replace("xmlns=", "xmlns:x=");
    let package = package.replace(SALES, &sheet, &prefixed);
    let mut s = open(&package);
    add(&mut s, "A1:A10", greater("7"));
    add(&mut s, "A1:A10", RuleTest::bar(Color::rgb(1, 2, 3)));
    let (mut read, saved) = again_from(&package, "prefix", &s);
    assert_eq!(filled(&mut read, 0), [8, 9, 10]);
    assert_eq!(told(&read), told(&s));
    let doc = roxmltree::Document::parse(saved.text(SALES)).unwrap();
    let names = [
        "conditionalFormatting",
        "cfRule",
        "formula",
        "extLst",
        "ext",
    ];
    let nodes = doc
        .descendants()
        .filter(|n| names.contains(&n.tag_name().name()));
    let mut count = 0;
    for node in nodes {
        assert!(
            node.tag_name().namespace().is_some(),
            "{:?}",
            node.tag_name()
        );
        count += 1;
    }
    assert!(count >= 8, "{count}");
}

#[test]
fn several_ranges_are_one_rule_where_that_is_clear() {
    let mut s = book();
    add(&mut s, "A1:A3, B1:B5", RuleTest::Same(true));
    assert_eq!(told(&s)[0].1, "A1:A3, B1:B5");
    // No range has the first row and the first column, so each part has its own formula.
    add(&mut s, "B1:B2, A5:A6", greater("=$B1"));
    let list = told(&s);
    assert_eq!(list.len(), 3);
    let tests: Vec<&RuleTest> = list.iter().map(|(spec, _)| &spec.test).collect();
    assert!(tests.contains(&&greater("=$B1")) && tests.contains(&&greater("=$B5")));
    assert_eq!(told(&again("ranges", &s).0), list);
}

#[test]
fn what_excel_would_refuse_is_refused() {
    let mut s = book();
    let top = |rank, is_percent| RuleTest::Top {
        rank,
        is_percent,
        is_bottom: false,
    };
    let limit = |limit| {
        RuleTest::Scale(vec![
            (limit, Color::rgb(0, 0, 0)),
            (Limit::Highest, Color::rgb(1, 1, 1)),
        ])
    };
    for (test, expected) in [
        (greater(""), VALUE_MESSAGE),
        (greater("="), VALUE_MESSAGE),
        (greater("=1+"), FORMULA_MESSAGE),
        (greater("={1,2}"), FORMULA_MESSAGE),
        (greater("=Sales!A1"), OTHER_SHEET_MESSAGE),
        (greater("=Table1[Sum]"), TABLE_NAME_MESSAGE),
        (greater(&"x".repeat(256)), TEXT_LENGTH_MESSAGE),
        (
            RuleTest::Text(TextTest::Begins, String::new()),
            VALUE_MESSAGE,
        ),
        (
            RuleTest::Compare(Compare::Between, "1".into(), " ".into()),
            VALUE_MESSAGE,
        ),
        (top(0, false), RANK_MESSAGE),
        (top(1001, false), RANK_MESSAGE),
        (top(101, true), PERCENT_RANK_MESSAGE),
        (limit(Limit::Number("a".into())), NUMBER_MESSAGE),
        (limit(Limit::Number("=A1".into())), ABSOLUTE_MESSAGE),
        (limit(Limit::Percent("101".into())), PERCENT_MESSAGE),
        (RuleTest::Other, OTHER_RULE_MESSAGE),
    ] {
        let text = message(s.add_format_rule(0, &areas("A1:A10"), &spec(test.clone())));
        assert!(text.contains(expected), "{test:?}: {text}");
    }
    let mut plain = spec(greater("1"));
    plain.format = DxfStyle::default();
    assert!(message(s.add_format_rule(0, &areas("A1"), &plain)).contains(LOOK_MESSAGE));
    assert!(message(s.add_format_rule(0, &[], &spec(greater("1")))).contains(AREAS_MESSAGE));
    assert!(!s.is_dirty());
    assert!(
        s.workbook().dxf_styles.is_empty(),
        "no format is left behind"
    );
    // Texts with these characters are fine.
    add(&mut s, "A1", greater("=\"a!b[c]{d}\""));
    add(&mut s, "A1", greater("=IFERROR($A$1,#N/A)"));
}

#[test]
fn values_are_typed_as_in_a_cell() {
    let mut s = book();
    let cases = [
        ("50%", "0.5"),
        ("1e3", "1000"),
        ("true", "TRUE"),
        ("007", "7"),
        ("-007.25", "-7.25"),
        ("٠٠٧", "7"),
        ("007%", "0.07"),
        ("2026-12-23", "46379"),
        ("2026/12/23", "46379"),
        ("٢٠٢٦-١٢-٢٣ 12:00", "46379.5"),
        ("2026-12-23T12:00", "46379.5"),
        ("2026-12-23 item 8", "2026-12-23 item 8"),
        ("1,000", "1000"),
        ("-1,234,567.5", "-1234567.5"),
        ("١٬٢٣٤٫٥", "1234.5"),
        ("٥٠", "50"),
        ("٥٠٪", "0.5"),
        ("1,250%", "12.5"),
        ("#n/a", "#N/A"),
        ("Item 5", "Item 5"),
        ("a 1,000", "a 1,000"),
        ("'1,000", "'1,000"),
    ];
    for (typed, shown) in cases {
        add(&mut s, "A1", greater(typed));
        assert_eq!(told(&s)[0].0.test, greater(shown), "{typed}");
    }
    // The file has the error itself, and the form shows it as it was typed.
    for typed in ["#N/A", "#DIV/0!"] {
        let mut s = book();
        add(&mut s, "A1", greater(typed));
        let name = format!("error-{}", typed.len());
        let (read, package) = again(&name, &s);
        assert!(package
            .text(SALES)
            .contains(&format!("<formula>{typed}</formula>")));
        assert_eq!(told(&read)[0].0.test, greater(typed));
    }
    // The smaller one comes first in the file, whatever the order was.
    add(
        &mut s,
        "A1:A10",
        RuleTest::Compare(Compare::Between, "6".into(), "4".into()),
    );
    let expected = RuleTest::Compare(Compare::Between, "4".into(), "6".into());
    assert_eq!(told(&s)[0].0.test, expected);
}

#[test]
fn cells_are_typed_in_many_ways() {
    for (typed, shown) in [
        ("A1:B10", "A1:B10"),
        ("=$A$1:$B$10", "A1:B10"),
        ("b2", "B2"),
        ("A1, C3:C5", "A1, C3:C5"),
        ("A1؛ C3", "A1, C3"),
        ("A:B", "A:B"),
        ("3:4", "3:4"),
    ] {
        assert_eq!(rule_areas_text(&areas(typed)), shown, "{typed}");
    }
    for wrong in [
        "", "A", "A1:", "Sales!A1", "XFE1", "A1048577", "0:3", "hello",
    ] {
        assert!(read_rule_areas(wrong).is_none(), "{wrong}");
    }
}

#[test]
fn a_sheet_with_a_rule_for_all_rows_can_be_sorted() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    s.sort_rows(0, 0, 9, 0, true).unwrap();
    assert_eq!(filled(&mut s, 0), [1, 2, 3]);
    assert_eq!(filled(&mut again("sorted", &s).0, 0), [1, 2, 3]);
    s.undo();
    let id = s.format_rules(0)[0].id;
    s.change_format_rule(0, id, &areas("A1:A5"), &spec(greater("7")))
        .unwrap();
    let text = s.sort_rows(0, 0, 9, 0, true).unwrap_err();
    assert!(text
        .to_string()
        .contains(jadawel_core::edit::SORT_RULES_MESSAGE));
}

#[test]
fn other_programs_write_named_rules_in_their_own_way() {
    let rule = |formula: &str| {
        format!(
            r#"<conditionalFormatting sqref="A1:A10" xmlns="{MAIN}"><cfRule type="containsText" priority="1" operator="containsText" text="x"><formula>{formula}</formula></cfRule></conditionalFormatting>"#
        )
    };
    let test = |formula| {
        with_rules(&rule(formula)).format_rules(0)[0]
            .spec
            .test
            .clone()
    };
    let known = RuleTest::Text(TextTest::Contains, "x".into());
    assert_eq!(test(r#"NOT(ISERROR(SEARCH("x",A1)))"#), known);
    assert_eq!(test(r#"NOT(ISERROR(SEARCH("y",B1)))"#), RuleTest::Other);
}

#[test]
fn a_lost_rule_is_still_named_after_another_is_added() {
    let rule = r#"<conditionalFormatting sqref="A1:A10"><cfRule type="expression" priority="1"><formula>$B1&gt;5</formula></cfRule></conditionalFormatting>"#;
    let mut s = with_rules(rule);
    // Only some references leave the sheet, so one formula cannot describe all rows.
    s.move_range(0, areas("B1:B2")[0], 1, (20, 5)).unwrap();
    let named = |s: &EditSession| {
        let losses = losses_on_save(s.workbook());
        losses.iter().map(|loss| loss.sheets.len()).sum::<usize>()
    };
    let lost = named(&s);
    assert!(lost > 0);
    add(&mut s, "B1:B10", greater("7"));
    assert_eq!(named(&s), lost);
    let id = s.format_rules(0)[0].id;
    s.remove_format_rule(0, id).unwrap();
    assert_eq!(named(&s), lost, "also when no rule is left");
    s.copy_sheet(0, None).unwrap();
    assert!(named(&s) > lost, "a copy does not have it either");
    while s.undo() {}
    assert_eq!(named(&s), 0);
}

#[test]
fn a_lost_rule_is_named_in_a_workbook_that_was_never_a_file() {
    let mut s = EditSession::new_blank(false);
    s.set_region(with_point());
    s.add_sheet("Two", false).unwrap();
    add(&mut s, "A1:A10", RuleTest::Formula("=$B1>5".into()));
    assert!(losses_on_save(s.workbook()).is_empty());
    // Only some references leave the sheet, so one formula cannot describe all rows.
    s.move_range(0, areas("B1:B2")[0], 1, (20, 5)).unwrap();
    assert!(!losses_on_save(s.workbook()).is_empty());
    add(&mut s, "B1:B10", greater("7"));
    assert!(!losses_on_save(s.workbook()).is_empty());
}

/// Every number would be smaller than a text, so nothing that looks like a number becomes one.
#[test]
fn a_number_is_never_taken_for_a_text() {
    let mut s = book();
    for typed in [
        "31/12/2025",
        "12/31/2025",
        "31-12-2025",
        "31.12.2025",
        "٣١/١٢/٢٠٢٥",
        "2025-13-45",
        "26-12-31",
        "1,5",
        "10,00",
        "1,00,000",
        "1،000",
        "12:30",
        "2025-12-31 8-10",
        "2025-12-31 8",
        "2025-12-31T08:00Z",
        "5 PM",
        "$5",
        "(5)",
        "1/2",
        "31 Dec 2025",
        "Dec 2025",
        "31 ديسمبر 2025",
        "1e999",
        "9007199254740993",
        "1234567890123456.7",
        "١٢٣٤٥٦٧٨٩٠١٢٣٤٥٦",
    ] {
        let test = RuleTest::Compare(Compare::Less, typed.into(), String::new());
        let text = message(s.add_format_rule(0, &areas("A1:A10"), &spec(test)));
        assert!(text.contains(NUMBER_LIKE_MESSAGE), "{typed}: {text}");
        let quoted = format!("'{typed}");
        add(&mut s, "A1:A10", greater(&quoted));
        assert_eq!(told(&s)[0].0.test, greater(&quoted));
    }
    let region = with_point();
    for (typed, number) in [("1,000", 1000.), ("٥٠", 50.), (" 7 ", 7.), ("1.5", 1.5)] {
        assert_eq!(typed_number(typed, region), Some(number), "{typed}");
    }
    assert_eq!(typed_number("1,5", region), None);
    // Where a comma may stand before the parts of one, it is not a thousand.
    for has_decimal_comma in [Some(true), None] {
        let region = Region {
            has_decimal_comma,
            ..region
        };
        let is_comma = has_decimal_comma == Some(true);
        assert_eq!(typed_number("1,500", region), is_comma.then_some(1.5));
        s.set_region(region);
        let unsure = if is_comma {
            ["1.5", "1,234,567"]
        } else {
            ["1,500", "1,500%"]
        };
        for typed in unsure {
            let test = RuleTest::Compare(Compare::Less, typed.into(), String::new());
            let text = message(s.add_format_rule(0, &areas("A1:A10"), &spec(test)));
            assert!(text.contains(NUMBER_LIKE_MESSAGE), "{typed}: {text}");
        }
        add(&mut s, "A1:A10", greater("١٬٥٠٠"));
        assert_eq!(told(&s)[0].0.test, greater("1500"));
    }
}

#[test]
fn a_rule_for_dates_shows_dates() {
    let mut s = book();
    let date = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("dd/mm/yyyy".into())),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 9, 0, &date).unwrap();
    for typed in ["2026-12-23", "2026-12-23 14:30", "2026-01-01 08:15:10"] {
        add(&mut s, "A1:A10", greater(typed));
        assert_eq!(told(&s)[0].0.test, greater(typed));
        add(&mut s, "B1:B10", greater(typed));
        assert_ne!(told(&s)[0].0.test, greater(typed), "no dates there");
    }
    // Dates come first here, but there are amounts beside them.
    for cells in ["A1:B10", "A1:A10, B1:B10"] {
        add(&mut s, cells, greater("1000"));
        assert_eq!(told(&s)[0].0.test, greater("1000"), "{cells}");
    }
    let list = told(&s);
    assert_eq!(told(&again("dates", &s).0), list);
}

#[test]
fn a_rule_without_a_priority_gets_one_that_the_format_allows() {
    let rule = |priority: &str, value: u32| {
        format!(
            r#"<cfRule type="cellIs"{priority} operator="greaterThan"><formula>{value}</formula></cfRule>"#
        )
    };
    let rules = [rule("", 1), rule(r#" priority="4""#, 2), rule("", 3)].concat();
    let mut s = with_rules(&format!(
        r#"<conditionalFormatting sqref="A1:A10">{rules}</conditionalFormatting>"#
    ));
    let list = s.format_rules(0);
    let order = |s: &EditSession| -> Vec<RuleTest> {
        told(s).into_iter().map(|(spec, _)| spec.test).collect()
    };
    assert_eq!(order(&s), ["2", "1", "3"].map(greater));
    s.change_format_rule(0, list[2].id, &areas("A1:A10"), &spec(greater("9")))
        .unwrap();
    assert_eq!(order(&s), ["2", "1", "9"].map(greater));
    let (read, package) = again("no-priority", &s);
    assert_eq!(order(&read), order(&s));
    assert!(!package.text(SALES).contains(&i64::MAX.to_string()));
}

#[test]
fn changing_only_the_fill_keeps_the_imported_negative_color() {
    let mut s = with_rules(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar></cfRule></conditionalFormatting>"#,
    );
    let mut rule = s.format_rules(0).remove(0);
    let RuleTest::Bar { fades, .. } = &mut rule.spec.test else {
        panic!()
    };
    *fades = false;
    s.change_format_rule(0, rule.id, &rule.areas, &rule.spec)
        .unwrap();
    let (read, package) = again("older-bar-fill", &s);
    assert!(package
        .text(SALES)
        .contains(r#"<x14:negativeFillColor rgb="FF638EC6""#));
    let RuleTest::Bar {
        color, negative, ..
    } = &told(&read)[0].0.test
    else {
        panic!()
    };
    assert_eq!(color, negative);
}

/// A bar from before 2010 has no newer half, and other lengths and no border.
#[test]
fn an_older_bar_stays_as_long_as_it_was() {
    let mut s = with_rules(
        r#"<conditionalFormatting sqref="A1:A10"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar></cfRule></conditionalFormatting>"#,
    );
    let bar = |s: &mut EditSession, row| look(s, row, 0).bar.unwrap();
    assert_eq!((bar(&mut s, 1).to, bar(&mut s, 10).to), (0.1, 0.9));
    let change = |s: &mut EditSession, solid: bool| {
        let rule = s.format_rules(0).remove(0);
        let mut spec = rule.spec;
        let RuleTest::Bar {
            color,
            negative,
            fades,
            ..
        } = &mut spec.test
        else {
            panic!("{spec:?}");
        };
        assert_eq!(*negative, *color);
        if !solid {
            *color = Color::rgb(200, 0, 0);
            *negative = *color;
        }
        *fades = !solid;
        s.change_format_rule(0, rule.id, &rule.areas, &spec)
            .unwrap();
        assert_eq!(told(s)[0].0, spec);
    };
    change(&mut s, false);
    let (mut read, package) = again("older-bar", &s);
    assert!(!package.text(SALES).contains("x14:dataBar"));
    change(&mut s, true);
    let (mut solid, package) = again("older-bar-solid", &s);
    assert!(package
        .text(SALES)
        .contains(r#"<x14:negativeFillColor rgb="FFC80000""#));
    assert_eq!(told(&solid), told(&s));
    for s in [&mut read, &mut solid, &mut s] {
        assert_eq!((bar(s, 1).to, bar(s, 10).to), (0.1, 0.9));
        assert!(bar(s, 10).border.is_none());
    }
    assert!(bar(&mut read, 10).fades && !bar(&mut solid, 10).fades);
}

#[test]
fn selection_exchanges_only_visible_priorities_in_one_step() {
    let mut s = book();
    add(&mut s, "B3:B9", greater("1"));
    add(&mut s, "D1:D9", greater("2"));
    add(&mut s, "A1:A2, F3", greater("3"));
    let selection = areas("B9:C10, F3:G4");
    let before = told(&s);
    let rules = s.format_rules(0);
    assert!(rules[0].intersects(&selection));
    assert!(!rules[1].intersects(&selection));
    assert!(rules[2].intersects(&selection));
    assert!(!s
        .move_format_rule_in(0, rules[0].id, true, Some(&selection))
        .unwrap());
    assert!(s
        .move_format_rule_in(0, rules[0].id, false, Some(&selection))
        .unwrap());
    let mut expected = before.clone();
    expected.swap(0, 2);
    assert_eq!(told(&s), expected);
    assert!(s.undo());
    assert_eq!(told(&s), before);
    assert!(s.redo());
    let (read, _) = again("selection-priority", &s);
    assert_eq!(told(&read), expected);
}

#[test]
fn duplicate_keeps_the_formula_stop_and_differential_format() {
    let mut s = book();
    let mut original = spec(RuleTest::Formula("=$B2=20".into()));
    original.stop = true;
    original.format.underline = Some(true);
    original.format.strikethrough = Some(true);
    original.format.num_fmt_id = Some(10);
    original.format.num_fmt_code = Some("0.00%".into());
    s.add_format_rule(0, &areas("A2:A8"), &original).unwrap();
    let id = s.format_rules(0)[0].id;
    s.duplicate_format_rule(0, id).unwrap();
    assert_eq!(told(&s)[0], told(&s)[1]);
    assert!(s.undo());
    assert_eq!(told(&s).len(), 1);
    assert!(s.redo());
    let copy = s.format_rules(0)[0].clone();
    s.change_format_rule(0, copy.id, &areas("C4:C10"), &copy.spec)
        .unwrap();
    let (read, package) = again("duplicate-formula", &s);
    assert_eq!(told(&read), told(&s));
    let xml = package.text(SALES);
    for fragment in [
        r#"priority="1""#,
        r#"priority="2""#,
        "<formula>$B4=20</formula>",
        "<formula>$B2=20</formula>",
    ] {
        assert!(xml.contains(fragment), "{xml}");
    }
    assert_eq!(xml.matches(r#"dxfId="0""#).count(), 2);
    let style = package.text("xl/styles.xml");
    for fragment in ["<u/>", "<strike/>", r#"formatCode="0.00%""#] {
        assert!(style.contains(fragment), "{style}");
    }
    let rules = read.format_rules(0);
    assert!(rules.iter().all(|rule| rule.spec.stop
        && rule.spec.format.underline == Some(true)
        && rule.spec.format.strikethrough == Some(true)
        && rule.spec.format.num_fmt_id == Some(10)));
}

#[test]
fn arabic_text_survives_duplication_and_row_insertion() {
    let mut s = book();
    s.set_cell_input(0, 1, 0, "طلب عاجل").unwrap();
    add(
        &mut s,
        "A2:A4",
        RuleTest::Text(TextTest::Contains, "عاجل".into()),
    );
    let id = s.format_rules(0)[0].id;
    s.duplicate_format_rule(0, id).unwrap();
    s.insert_rows(0, 0, 1).unwrap();
    let (mut read, _) = again("duplicate-arabic", &s);
    assert_eq!(filled(&mut read, 0), [3]);
    assert_eq!(told(&read).len(), 2);
    assert!(told(&read).iter().all(|(rule, cells)| cells == "A3:A5"
        && rule.test == RuleTest::Text(TextTest::Contains, "عاجل".into())));
}

#[test]
fn custom_sort_uses_displayed_rule_colour() {
    use jadawel_core::edit::{SortLevel, SortOn};
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    let color = red().fill_color.unwrap();
    s.custom_sort(
        0,
        areas("A1:B10")[0],
        Default::default(),
        &[SortLevel {
            key: 0,
            descending: false,
            on: SortOn::Color { color, font: false },
        }],
    )
    .unwrap();
    assert_eq!(filled(&mut s, 0), [1, 2, 3]);
    assert!(s.undo());
    assert_eq!(filled(&mut s, 0), [8, 9, 10]);
    assert!(s.redo());
    assert_eq!(filled(&mut s, 0), [1, 2, 3]);
}
