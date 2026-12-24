// SPDX-License-Identifier: MPL-2.0
//! Rules of conditional formatting that go along when cells are copied or filled.
use jadawel_core::model::{Color, MergedRange};
use jadawel_core::rules::*;
use jadawel_core::table::DxfStyle;
use jadawel_core::{
    rule_areas_text, Clip, EditSession, ExcelKind, FillDirection, PasteMode, PasteReport,
};

mod cells;
mod package;
use cells::{at, copy, filter, paste, put, saved};
use package::{Package, SALES};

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

/// A kind of rule that Jadawel does not know stays where it is, and the report says so.
#[test]
fn an_unknown_rule_is_not_copied_and_not_lost() {
    let rule = r#"<conditionalFormatting sqref="B2:B4"><cfRule type="somethingNew" priority="4" text="a"/></conditionalFormatting>"#;
    let package = Package::new().after(SALES, "</sheetData>", rule);
    let mut s = open(&package);
    let clip = copy(&s, "B2:B3");
    assert_eq!(paste(&mut s, "D2", &clip).rules_left, 1);
    assert_eq!(fill(&mut s, "B4:B6", FillDirection::Down), 1);
    assert_eq!(told(&s), [one(RuleTest::Other, "B2:B4")]);
    let bytes = jadawel_core::write_excel(s.workbook(), ExcelKind::Xlsx).unwrap();
    assert!(Package::read(&bytes).text(SALES).contains(rule));
}
