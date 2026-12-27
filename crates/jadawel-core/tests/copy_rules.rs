// SPDX-License-Identifier: MPL-2.0
//! Rules of conditional formatting that go along when cells are copied or filled.
use jadawel_core::model::{Color, MergedRange};
use jadawel_core::rules::*;
use jadawel_core::table::DxfStyle;
use jadawel_core::{
    rule_areas_text, CellLook, Clip, EditSession, ExcelKind, FillDirection, PasteMode, PasteReport,
};

mod cells;
mod package;
use cells::{at, copy, filter, paste, put, saved};
use package::{Package, ARABIC_NAME, SALES};

fn open(package: &Package) -> EditSession {
    EditSession::open(&package.bytes(), Some("a.xlsx"), &Default::default()).unwrap()
}

/// Two sheets, where A is 1 to 10 and B is 10 to 100.
fn book() -> EditSession {
    open(&Package::new())
}

fn spec(test: RuleTest) -> RuleSpec {
    let format = match test.has_format() {
        true => ReadyLook::RedFillDarkText.format(),
        false => DxfStyle::default(),
    };
    RuleSpec {
        test,
        format,
        stop: false,
    }
}

fn greater(than: &str) -> RuleTest {
    RuleTest::Compare(Compare::Greater, than.into(), String::new())
}

fn scale() -> RuleTest {
    RuleTest::scale(&[Color::rgb(248, 105, 107), Color::rgb(99, 190, 123)])
}

fn formula(text: &str) -> RuleTest {
    RuleTest::Formula(text.into())
}

fn add(s: &mut EditSession, cells: &str, test: RuleTest) {
    s.add_format_rule(0, &[at(cells)], &spec(test)).unwrap();
}

/// What the rules of a sheet say, and where.
fn on(s: &EditSession, sheet: usize) -> Vec<(RuleTest, String)> {
    let rules = s.format_rules(sheet).into_iter();
    rules
        .map(|rule| (rule.spec.test, rule_areas_text(&rule.areas)))
        .collect()
}

fn told(s: &EditSession) -> Vec<(RuleTest, String)> {
    on(s, 0)
}

fn one(test: RuleTest, cells: &str) -> (RuleTest, String) {
    (test, cells.into())
}

/// The rows of a column that a rule fills.
fn filled(s: &mut EditSession, sheet: usize, col: u32) -> Vec<u32> {
    let rules = s.rules(sheet);
    let has_fill = |row: &u32| {
        let look = rules
            .as_ref()
            .and_then(|rules| rules.look(s.workbook(), (row - 1, col)));
        look.is_some_and(|look| look.format.fill_color.is_some())
    };
    (1..=12).filter(has_fill).collect()
}

fn again(s: &EditSession) -> EditSession {
    let bytes = jadawel_core::write_excel(s.workbook(), ExcelKind::Xlsx).unwrap();
    open(&Package::read(&bytes))
}

fn fill(s: &mut EditSession, range: &str, direction: FillDirection) -> usize {
    let MergedRange {
        start_row,
        start_col,
        end_row,
        end_col,
    } = at(range);
    s.fill_range(0, start_row, start_col, end_row, end_col, direction)
        .unwrap()
        .rules_left
}

fn paste_on(s: &mut EditSession, sheet: usize, to: &str, clip: &Clip) -> PasteReport {
    s.paste(sheet, at(to), clip, PasteMode::All).unwrap()
}

#[test]
fn a_pasted_cell_joins_the_rule_and_does_not_repeat_it() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    let before = saved(&s);
    let clip = copy(&s, "A7:A9");
    assert_eq!(paste(&mut s, "D1", &clip).rules_left, 0);
    let after = told(&s);
    assert_eq!(after, [one(greater("7"), "A1:A10, D1:D3")]);
    assert_eq!(filled(&mut s, 0, 3), [2, 3]);
    // Again, somewhere else, and in the rule itself.
    paste(&mut s, "D1", &clip);
    assert_eq!(told(&s), after);
    assert!(s.undo() && s.undo());
    assert!(before == saved(&s), "one undo for each paste");
    assert!(s.redo());
    assert_eq!(told(&s), after);
    paste(&mut s, "A1", &clip);
    assert_eq!(told(&s), after);
    let mut read = again(&s);
    assert_eq!(told(&read), after);
    assert_eq!(filled(&mut read, 0, 3), [2, 3]);
}

#[test]
fn a_relative_formula_looks_at_the_new_cells() {
    let mut s = book();
    add(&mut s, "A1:A10", formula("=A1>7"));
    let clip = copy(&s, "A7:A9");
    paste(&mut s, "D5", &clip);
    assert_eq!(filled(&mut s, 0, 3), [6, 7]);
    assert_eq!(told(&s), [one(formula("=A1>7"), "A1:A10, D5:D7")]);
    // Above and to the left of the rule, so that no cell is the first one of all.
    let mut s = book();
    add(&mut s, "B3:B10", formula("=B3>70"));
    let clip = copy(&s, "B7:B9");
    paste(&mut s, "D1", &clip);
    assert_eq!(filled(&mut s, 0, 3), [2, 3]);
    assert_eq!(filled(&mut s, 0, 1), [8, 9, 10]);
    let mut rules = told(&s);
    rules.sort_by(|a, b| a.1.cmp(&b.1));
    let wanted = [
        one(formula("=B3>70"), "B3:B10"),
        one(formula("=D1>70"), "D1:D3"),
    ];
    assert_eq!(rules, wanted);
    assert_eq!(filled(&mut again(&s), 0, 3), [2, 3]);
}

#[test]
fn rules_go_to_another_sheet_in_their_order() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    add(&mut s, "A1:A10", greater("8"));
    let clip = copy(&s, "A8:A9");
    for _ in 0..2 {
        paste_on(&mut s, 1, "D1", &clip);
        let wanted = [one(greater("8"), "D1:D2"), one(greater("7"), "D1:D2")];
        assert_eq!(on(&s, 1), wanted);
    }
    assert_eq!(filled(&mut s, 1, 3), [1, 2]);
    assert_eq!(told(&s).len(), 2);
    assert_eq!(on(&again(&s), 1), on(&s, 1));
}

fn population_rules() -> [RuleTest; 4] {
    [
        scale(),
        RuleTest::bar(Color::rgb(8, 90, 20)),
        RuleTest::icons("3Stars"),
        RuleTest::Top {
            rank: 1,
            is_percent: false,
            is_bottom: false,
        },
    ]
}

fn check_disjoint_paste(test: RuleTest, sheet: usize) {
    let mut s = book();
    add(&mut s, "A1:A10", test.clone());
    if sheet != 0 {
        // Even an identical rule at the source coordinates on the other sheet is separate.
        s.add_format_rule(sheet, &[at("A1:A10")], &spec(test.clone()))
            .unwrap();
    }
    let separate = |s: &EditSession| {
        let mut rules = on(s, sheet);
        rules.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(
            rules,
            [one(test.clone(), "A1:A10"), one(test.clone(), "F1:F10")]
        );
        if sheet != 0 {
            assert_eq!(told(s), [one(test.clone(), "A1:A10")]);
        }
    };
    let look =
        |s: &mut EditSession, index, col| s.rules(index).unwrap().look(s.workbook(), (9, col));
    let high = look(&mut s, 0, 0);
    assert!(high.is_some());
    let before = saved(&s);
    let clip = copy(&s, "A1:A10");
    assert_eq!(paste_on(&mut s, sheet, "F1", &clip).rules_left, 0);
    separate(&s);
    let package = Package::read(&saved(&s));
    let xml = package.text(if sheet == 0 { SALES } else { package::ARABIC });
    assert!(xml.contains(r#"sqref="A1:A10""#));
    assert!(xml.contains(r#"sqref="F1:F10""#));
    assert!(s.undo());
    assert!(
        before == saved(&s),
        "one undo restores both values and rules"
    );
    assert!(s.redo());
    separate(&s);
    paste_on(&mut s, sheet, "F1", &clip);
    separate(&s);
    assert_eq!(look(&mut s, sheet, 5), high);
    // Only F10 loses its maximum color, full bar, highest icon or top rank.
    s.set_cell_input(sheet, 0, 5, "1000").unwrap();
    let changed = look(&mut s, sheet, 5);
    assert_ne!(changed, high);
    assert_eq!(look(&mut s, 0, 0), high);
    let mut read = again(&s);
    separate(&read);
    assert_eq!(look(&mut read, 0, 0), high);
    assert_eq!(look(&mut read, sheet, 0), high);
    assert_eq!(look(&mut read, sheet, 5), changed);
}

// Desktop Excel 16.0 build 20625, A1:A10 filled with 1..10. Both Range.Copy
// with a destination and clipboard copy followed by Worksheet.Paste at F1
// gave independent AppliesTo ranges, saved as separate worksheet sqrefs.
#[test]
fn a_disjoint_paste_on_the_same_sheet_keeps_the_original_colors_and_ranks() {
    for test in population_rules() {
        check_disjoint_paste(test, 0);
    }
}

#[test]
fn another_sheet_gets_an_independent_population_even_with_a_matching_rule() {
    for test in population_rules() {
        check_disjoint_paste(test, 1);
    }
}

#[test]
fn a_pasted_three_color_scale_uses_its_own_median() {
    let mut s = book();
    add(
        &mut s,
        "A1:A10",
        RuleTest::scale(&[
            Color::rgb(0, 0, 0),
            Color::rgb(255, 255, 255),
            Color::rgb(0, 0, 255),
        ]),
    );
    let clip = copy(&s, "A1:A10");
    paste(&mut s, "F1", &clip);
    put(&mut s, "F1", "20");
    let rules = s.rules(0).unwrap();
    let ink = |col| {
        rules
            .look(s.workbook(), (4, col))
            .unwrap()
            .format
            .fill_color
    };
    // A5 and F5 both hold 5. The first ramp runs from 1 to 5.5 in A and 2 to 6.5 in F.
    assert_eq!(ink(0), Some(Color::rgb(227, 227, 227)));
    assert_eq!(ink(5), Some(Color::rgb(170, 170, 170)));
}

/// A color scale on more cells has other colors, so only cells beside it are added.
#[test]
fn a_rule_that_compares_cells_only_grows_beside_itself() {
    let mut s = book();
    add(&mut s, "A1:A10", scale());
    let clip = copy(&s, "A1:A3");
    paste(&mut s, "A11", &clip);
    assert_eq!(told(&s), [one(scale(), "A1:A13")]);
    paste(&mut s, "F1", &clip);
    let mut rules = told(&s);
    rules.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(rules, [one(scale(), "A1:A13"), one(scale(), "F1:F3")]);
    assert_eq!(told(&again(&s)), told(&s));
}

#[test]
fn the_cells_lose_the_rules_they_had() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("0"));
    let clip = copy(&s, "C1:C3");
    paste(&mut s, "A1", &clip);
    assert_eq!(told(&s), [one(greater("0"), "A4:A10")]);
    // Only values, or text of another program, change no rules.
    let clip = copy(&s, "A5");
    s.paste(0, at("D1"), &clip, PasteMode::Values).unwrap();
    s.paste(0, at("A6"), &copy(&s, "C1"), PasteMode::Values)
        .unwrap();
    assert_eq!(told(&s), [one(greater("0"), "A4:A10")]);
}

#[test]
fn filled_cells_get_the_rules_of_the_first_ones() {
    let mut s = book();
    add(&mut s, "A1", greater("0"));
    add(&mut s, "A4:A5", greater("99"));
    assert_eq!(fill(&mut s, "A1:A5", FillDirection::Down), 0);
    assert_eq!(told(&s), [one(greater("0"), "A1:A5")]);
    assert_eq!(fill(&mut s, "A1:C5", FillDirection::Right), 0);
    assert_eq!(told(&s), [one(greater("0"), "A1:C5")]);
    assert_eq!(filled(&mut s, 0, 2), [1, 2, 3, 4, 5]);
    assert!(s.undo() && s.undo());
    let wanted = [one(greater("99"), "A4:A5"), one(greater("0"), "A1")];
    assert_eq!(told(&s), wanted);
    assert!(s.redo() && s.redo());
    assert_eq!(told(&again(&s)), [one(greater("0"), "A1:C5")]);
}

#[test]
fn rows_that_a_filter_hides_keep_their_rules() {
    let mut s = book();
    put(&mut s, "A1", "Number");
    add(&mut s, "A3", greater("0"));
    filter(&mut s, "A1:B10", 0, &["3", "5", "9"]);
    fill(&mut s, "A3:A9", FillDirection::Down);
    assert_eq!(told(&s), [one(greater("0"), "A3, A5, A9")]);
}

fn block(cells: &str, rule: &str) -> String {
    format!(r#"<conditionalFormatting sqref="{cells}">{rule}</conditionalFormatting>"#)
}

fn with_rules(rules: &str) -> EditSession {
    open(&Package::new().after(SALES, "</sheetData>", rules))
}

/// The sheet with the rules as a save writes it.
fn sheet_text(s: &EditSession) -> String {
    let bytes = jadawel_core::write_excel(s.workbook(), ExcelKind::Xlsx).unwrap();
    Package::read(&bytes).text(SALES).to_string()
}

/// A kind of rule that Jadawel does not know stays where it is, and the report says so.
#[test]
fn an_unknown_rule_is_not_copied_and_not_lost() {
    let rule = block(
        "B2:B4",
        r#"<cfRule type="somethingNew" priority="4" text="a"/>"#,
    );
    let mut s = with_rules(&rule);
    let clip = copy(&s, "B2:B3");
    assert_eq!(paste(&mut s, "D2", &clip).rules_left, 1);
    // B5 and B6 do not get it.
    assert_eq!(fill(&mut s, "B4:B6", FillDirection::Down), 1);
    assert_eq!(told(&s), [one(RuleTest::Other, "B2:B4")]);
    assert!(sheet_text(&s).contains(&rule));
}

/// The cells had the rule before and would get it back, so nothing is lost and there is
/// nothing to say.
#[test]
fn a_rule_that_cannot_be_written_stays_on_its_cells() {
    let unknown = r#"<cfRule type="somethingNew" priority="4" text="a"/>"#;
    let elsewhere = format!(
        r#"<cfRule type="expression" priority="4"><formula>B2&gt;'{ARABIC_NAME}'!$B$1</formula></cfRule>"#
    );
    for rule in [unknown, &elsewhere] {
        let text = block("B2:B10", rule);
        let mut s = with_rules(&text);
        let before = told(&s);
        assert_eq!(before.len(), 1);
        assert_eq!(fill(&mut s, "B2:B10", FillDirection::Down), 0);
        assert_eq!(told(&s), before, "{rule}");
        let clip = copy(&s, "B2");
        assert_eq!(paste(&mut s, "B5", &clip).rules_left, 0);
        assert_eq!(told(&s), before, "{rule}");
        assert!(sheet_text(&s).contains(&text), "{rule}");
        // Partly on cells that have it.
        let clip = copy(&s, "B2:B4");
        assert_eq!(paste(&mut s, "B9", &clip).rules_left, 1);
        assert_eq!(told(&s), before, "{rule}");
        // A copy of a cell without the rule still takes it away.
        let clip = copy(&s, "D2");
        assert_eq!(paste(&mut s, "B10", &clip).rules_left, 0);
        assert_eq!(told(&s), [one(before[0].0.clone(), "B2:B9")], "{rule}");
    }
}

#[test]
fn other_rules_are_cleared_beside_one_that_stays() {
    let rules = block(
        "B2:B10",
        r#"<cfRule type="somethingNew" priority="4" text="a"/>"#,
    );
    let mut s = with_rules(&rules);
    add(&mut s, "B5:B6", greater("0"));
    let clip = copy(&s, "B2");
    assert_eq!(paste(&mut s, "B5", &clip).rules_left, 0);
    let mut rules = told(&s);
    rules.sort_by(|a, b| a.1.cmp(&b.1));
    let wanted = [one(RuleTest::Other, "B2:B10"), one(greater("0"), "B6")];
    assert_eq!(rules, wanted);
}

/// The first rule cannot be written again and stays. The second one is added again, and still
/// comes after it.
#[test]
fn a_rule_that_stays_keeps_its_place_before_the_others() {
    let first = format!(
        r#"<cfRule type="expression" priority="1"><formula>B2&gt;'{ARABIC_NAME}'!$B$1</formula></cfRule>"#
    );
    let second = r#"<cfRule type="cellIs" priority="2" operator="greaterThan"><formula>0</formula></cfRule>"#;
    for (rules, is_first) in [([&*first, second], true), ([second, &*first], false)] {
        // The order in the text makes no difference.
        let text: String = rules.iter().map(|rule| block("B2:B10", rule)).collect();
        let mut s = with_rules(&text);
        let before = told(&s);
        assert_eq!(before.len(), 2);
        assert_eq!(before[1], one(greater("0"), "B2:B10"));
        let clip = copy(&s, "B2");
        assert_eq!(paste(&mut s, "B2:B10", &clip).rules_left, 0);
        assert_eq!(told(&s), before, "{is_first}");
        assert_eq!(fill(&mut s, "B2:B10", FillDirection::Down), 0);
        assert_eq!(told(&s), before, "{is_first}");
        assert_eq!(told(&again(&s)), before, "{is_first}");
    }
}

/// Both are icons of the newer form, which cannot be written, and only their limits differ.
#[test]
fn unknown_rules_with_other_limits_are_not_the_same() {
    let icons = |cells: &str, priority: u32, limits: [&str; 3]| {
        let limits = limits
            .map(|limit| format!(r#"<x14:cfvo type="percent"><xm:f>{limit}</xm:f></x14:cfvo>"#));
        format!(
            r#"<x14:conditionalFormatting><x14:cfRule type="iconSet" priority="{priority}" id="{{00000000-0000-0000-0000-00000000000{priority}}}"><x14:iconSet iconSet="3Stars">{}</x14:iconSet></x14:cfRule><xm:sqref>{cells}</xm:sqref></x14:conditionalFormatting>"#,
            limits.concat()
        )
    };
    let rules = format!(
        r#"<extLst><ext xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main" uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}"><x14:conditionalFormattings>{}{}</x14:conditionalFormattings></ext></extLst>"#,
        icons("B2:B10", 1, ["0", "33", "67"]),
        icons("C2:C10", 2, ["0", "20", "80"]),
    );
    let mut s = with_rules(&rules);
    let before = [
        one(RuleTest::Other, "B2:B10"),
        one(RuleTest::Other, "C2:C10"),
    ];
    assert_eq!(told(&s), before);
    let clip = copy(&s, "B2");
    assert!(!clip.has_rule_formulas());
    assert_eq!(paste(&mut s, "B5", &clip).rules_left, 0);
    assert_eq!(told(&s), before);
    // C5 loses its own rule, and does not get the other one.
    assert_eq!(paste(&mut s, "C5", &clip).rules_left, 1);
    let after = [
        one(RuleTest::Other, "B2:B10"),
        one(RuleTest::Other, "C2:C4, C6:C10"),
    ];
    assert_eq!(told(&s), after);
}

/// A rule for a whole block of cells without a first one cannot lose some of them.
#[test]
fn the_report_says_when_the_cells_keep_their_rules() {
    let rule = r#"<cfRule type="aboveAverage" priority="1"/>"#;
    let rule = rule.replace("/>", "><formula>B2</formula></cfRule>");
    let mut s = with_rules(&block("B2:C9", &rule));
    let before = told(&s);
    let clip = copy(&s, "E1");
    let report = paste(&mut s, "B2", &clip);
    assert_eq!((report.rules_left, report.rules_kept), (0, true));
    assert_eq!(told(&s), before);
    let report = paste(&mut s, "E5", &clip);
    assert_eq!((report.rules_left, report.rules_kept), (0, false));
}

/// Files that were edited for years have a small rule for almost every cell.
#[test]
fn thousands_of_small_rules_are_copied_in_time() {
    const COUNT: usize = 3000;
    let rules = (1..=COUNT).map(|row| {
        let (kind, formula) = match row % 2 {
            0 => (r#"type="cellIs" operator="greaterThan""#, row.to_string()),
            _ => (r#"type="expression""#, format!("$F{row}&gt;{row}")),
        };
        let rule =
            format!(r#"<cfRule {kind} priority="{row}"><formula>{formula}</formula></cfRule>"#);
        block(&format!("A{row}"), &rule)
    });
    let rules: String = rules.collect();
    let mut s = with_rules(&rules);
    assert_eq!(told(&s).len(), COUNT);
    let start = std::time::Instant::now();
    let clip = copy(&s, &format!("A1:A{COUNT}"));
    let there = paste_on(&mut s, 0, "D1", &clip);
    let elsewhere = paste_on(&mut s, 1, "D1", &clip);
    let taken = start.elapsed();
    assert_eq!((there.rules_left, elsewhere.rules_left), (0, 0));
    for (sheet, first, last) in [
        (0, "A1, D1", format!("A{COUNT}, D{COUNT}")),
        (1, "D1", format!("D{COUNT}")),
    ] {
        let rules = on(&s, sheet);
        assert_eq!(rules.len(), COUNT);
        assert_eq!((&*rules[0].1, &rules[COUNT - 1].1), (first, &last));
    }
    // It took minutes when the rules were read again for each one that is copied.
    assert!(taken.as_secs() < 20, "{taken:?}");
}

/// The window refuses such a copy after rows or columns have moved.
#[test]
fn a_copy_knows_whether_its_rules_have_formulas() {
    for (test, wanted) in [
        (greater("7"), false),
        (greater("=$F$1"), true),
        (formula("=A1>$F$1"), true),
        (scale(), false),
        (RuleTest::Same(true), false),
    ] {
        let mut s = book();
        add(&mut s, "A1:A10", test.clone());
        assert_eq!(copy(&s, "A3").has_rule_formulas(), wanted, "{test:?}");
        assert!(!copy(&s, "C3").has_rule_formulas());
    }
}

#[test]
fn a_copied_format_brings_its_rules() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    let look = CellLook::of(s.workbook(), 0, at("A7:A9")).unwrap();
    let report = s.paint(0, at("D1"), &look).unwrap();
    assert_eq!((report.rules_left, report.rules_kept), (0, false));
    assert_eq!(told(&s), [one(greater("7"), "A1:A10, D1:D3")]);
    // A format without rules takes them away.
    let look = CellLook::of(s.workbook(), 0, at("F1")).unwrap();
    s.paint(0, at("D1:D3"), &look).unwrap();
    assert_eq!(told(&s), [one(greater("7"), "A1:A10")]);
    assert!(s.undo());
    assert_eq!(told(&again(&s)), [one(greater("7"), "A1:A10, D1:D3")]);
}

#[test]
fn several_areas_bring_their_rules_in_order() {
    let mut s = book();
    add(&mut s, "A1:A3", greater("7"));
    add(&mut s, "C1:C3", greater("9"));
    let clip = {
        let wb = s.workbook();
        Clip::copy_areas(
            wb,
            &wb.sheets[0],
            std::slice::from_ref(&(0..=2)),
            &[0..=0, 2..=2],
        )
    };
    assert_eq!(paste(&mut s, "F1", &clip).rules_left, 0);
    let mut rules = told(&s);
    rules.sort_by(|a, b| a.1.cmp(&b.1));
    let expected = [
        one(greater("7"), "A1:A3, F1:F3"),
        one(greater("9"), "C1:C3, G1:G3"),
    ];
    assert_eq!(rules, expected);
}

#[test]
fn cut_across_sheets_moves_only_the_selected_part_in_one_step() {
    let mut s = book();
    add(&mut s, "A1:A10", formula("=A1>$B$1"));
    s.add_format_rule(1, &[at("D4:D6")], &spec(greater("3")))
        .unwrap();
    let before = saved(&s);
    s.move_range(0, at("A3:A5"), 1, (3, 3)).unwrap();
    let check = |s: &EditSession| {
        assert_eq!(told(s), [one(formula("=A1>$B$1"), "A1:A2, A6:A10")]);
        assert_eq!(on(s, 1), [one(formula("=D4>$B$1"), "D4:D6")]);
        assert!(jadawel_core::losses::losses_on_save(s.workbook()).is_empty());
    };
    check(&s);
    check(&again(&s));
    assert!(s.undo());
    assert!(before == saved(&s));
    assert!(s.redo());
    check(&s);
}

#[test]
fn cut_can_overlap_the_source_and_move_a_scale_again() {
    let mut s = book();
    add(&mut s, "A2:A5", scale());
    s.move_range(0, at("A2:A5"), 0, (2, 0)).unwrap();
    assert_eq!(told(&s), [one(scale(), "A3:A6")]);
    s.move_range(0, at("A3:A6"), 1, (0, 3)).unwrap();
    assert!(told(&s).is_empty());
    assert_eq!(on(&again(&s), 1), [one(scale(), "D1:D4")]);
}

#[test]
fn cut_keeps_unknown_rules_on_both_sides() {
    let rule = block(
        "B2:B4",
        r#"<cfRule type="somethingNew" priority="4" text="a"/>"#,
    );
    for (from, to, source, target) in [
        (0, 1, "B2", (1, 3)),
        (1, 0, "D2", (1, 1)),
        (0, 0, "B2", (1, 3)),
    ] {
        let mut s = with_rules(&rule);
        s.move_range(from, at(source), to, target).unwrap();
        assert!(sheet_text(&s).contains(&rule));
        assert!(on(&s, 1).is_empty());
    }
}

#[test]
fn a_native_clip_can_take_rules_to_another_workbook() {
    let mut from = book();
    add(&mut from, "A1:A10", greater("7"));
    let clip = copy(&from, "A7:A9");
    let mut to = book();
    to.paste(0, at("D1"), &clip, PasteMode::Values).unwrap();
    assert!(told(&to).is_empty());
    paste(&mut to, "D1", &clip);
    assert_eq!(told(&to), [one(greater("7"), "D1:D3")]);
    assert_eq!(filled(&mut again(&to), 0, 3), [2, 3]);
}

#[test]
fn an_html_clip_leaves_the_destinations_rules_alone() {
    let mut s = book();
    add(&mut s, "A1:A10", greater("7"));
    add(&mut s, "D1:D3", greater("1"));
    let before = told(&s);
    let html = copy(&s, "A7:A9").to_html(s.workbook(), "other-window");
    let clip = Clip::from_html(&html, None).unwrap();
    paste(&mut s, "D1", &clip);
    assert_eq!(told(&s), before);
}

#[test]
fn other_rules_follow_references_to_the_cut_cells() {
    let mut s = book();
    add(&mut s, "A1", greater("7"));
    add(&mut s, "C1", formula("=$A$1>0"));
    s.move_range(0, at("A1"), 0, (1, 3)).unwrap();
    let after = told(&again(&s));
    assert!(after.contains(&one(formula("=$D$2>0"), "C1")));
    assert!(after.contains(&one(greater("7"), "D2")));
}
