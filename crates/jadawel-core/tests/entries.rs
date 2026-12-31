// SPDX-License-Identifier: MPL-2.0
//! Data validation: which values fit, what the lists have, and what a file then says.
use jadawel_core::losses::losses_on_save;
use jadawel_core::model::MergedRange;
use jadawel_core::rules::{Compare, FORMULA_MESSAGE};
use jadawel_core::typing::Region;
use jadawel_core::validation::*;
use jadawel_core::{read_rule_areas, rule_areas_text, EditSession, FillDirection, PasteMode};

mod cells;
mod package;
use cells::{at, copy, paste, put, saved, shown};
use package::{Package, ARABIC, ARABIC_NAME, MAIN, SALES};

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";

fn open(package: &Package) -> EditSession {
    let bytes = package.bytes();
    let mut s = EditSession::open(&bytes, Some("a.xlsx"), &Default::default()).unwrap();
    s.set_region(Region {
        has_decimal_comma: Some(false),
        ..Default::default()
    });
    s
}

/// Two sheets, where A is 1 to 10 and B is 10 to 100.
fn book() -> EditSession {
    open(&Package::new())
}

fn list(rules: &str) -> String {
    let count = rules.matches("<dataValidation ").count();
    format!(r#"<dataValidations count="{count}">{rules}</dataValidations>"#)
}

fn with(rules: &str) -> EditSession {
    open(&Package::new().after(SALES, "</sheetData>", &list(rules)))
}

fn again(s: &EditSession) -> EditSession {
    open(&Package::read(&saved(s)))
}

fn sheet(s: &EditSession) -> String {
    Package::read(&saved(s)).text(SALES).to_owned()
}

fn areas(text: &str) -> Vec<MergedRange> {
    read_rule_areas(text).unwrap()
}

fn rule(test: EntryTest) -> EntryRule {
    EntryRule {
        test,
        ..Default::default()
    }
}

fn limit(kind: Kind, compare: Compare, one: &str, two: &str) -> EntryRule {
    rule(EntryTest::Limit(kind, compare, one.into(), two.into()))
}

fn items(items: &[&str]) -> EntryRule {
    let items = items.iter().map(|item| (*item).to_owned()).collect();
    rule(EntryTest::List(ListSource::Items(items)))
}

fn source(cells: &str) -> EntryRule {
    rule(EntryTest::List(ListSource::Cells(cells.into())))
}

fn formula(text: &str) -> EntryRule {
    rule(EntryTest::Formula(text.into()))
}

fn add(s: &mut EditSession, cells: &str, rule: &EntryRule) {
    s.add_entry_rule(0, &areas(cells), rule).unwrap();
}

fn refused(s: &mut EditSession, cells: &str, rule: &EntryRule) -> String {
    let before = saved(s);
    let error = s.add_entry_rule(0, &areas(cells), rule).unwrap_err();
    assert!(before == saved(s) && !s.can_undo(), "nothing changed");
    error.to_string()
}

fn fits(s: &mut EditSession, cell: &str, typed: &str) -> bool {
    let c = at(cell);
    let before = saved(s);
    let found = s.check_entry(0, c.start_row, c.start_col, typed).unwrap();
    assert!(before == saved(s), "only a look");
    found.is_none()
}

fn told(s: &mut EditSession, sheet: usize) -> Vec<(EntryTest, String)> {
    let rules = s.entry_rules(sheet).unwrap();
    let rules = rules.rules();
    rules
        .map(|info| (info.rule.test.clone(), rule_areas_text(&info.areas)))
        .collect()
}

fn listed(s: &mut EditSession, cell: &str) -> Vec<String> {
    let c = at(cell);
    let list = s.entry_list(0, c.start_row, c.start_col).unwrap();
    assert!(!list.is_unknown && list.more == 0);
    list.items.into_iter().map(|item| item.text).collect()
}

fn misfits(s: &mut EditSession, cells: &str) -> Vec<(u32, u32)> {
    let found = s.misfits(0, &[at(cells)]);
    assert!(!found.is_cut);
    let cells = found.cells.iter();
    cells.map(|cell| (cell.row + 1, cell.col + 1)).collect()
}

#[test]
fn limits_say_which_values_fit() {
    let cases: [(EntryRule, &[&str], &[&str]); 9] = [
        (
            limit(Kind::Whole, Compare::Between, "1", "10"),
            &["1", "10", "5"],
            &["0", "11", "5.5", "five"],
        ),
        (
            limit(Kind::Decimal, Compare::NotBetween, "0.5", "1"),
            &["0.4", "2"],
            &["0.5", "0.75", "x"],
        ),
        (
            limit(Kind::Date, Compare::GreaterOrEqual, "2026-01-01", ""),
            &["2026-01-01", "2026-12-31"],
            &["2025-12-31", "soon"],
        ),
        (
            limit(Kind::Time, Compare::Less, "12:00", ""),
            &["11:59", "0:00"],
            &["12:00", "18:30"],
        ),
        (
            limit(Kind::Length, Compare::LessOrEqual, "4", ""),
            &["أربع", "1234"],
            &["12345", "طويلة جدا"],
        ),
        (
            limit(Kind::Whole, Compare::Equal, "=$A$3", ""),
            &["3"],
            &["4"],
        ),
        (formula("=D1>A1"), &["2", "7"], &["1", "0"]),
        (items(&["Yes", "No", "12"]), &["Yes", "12"], &["yes", "13"]),
        (source("=$B$1:$B$3"), &["10", "30"], &["40", "ten"]),
    ];
    for (rule, good, bad) in cases {
        let mut s = book();
        add(&mut s, "D1:D5", &rule);
        let mut read = again(&s);
        for s in [&mut s, &mut read] {
            for typed in good {
                assert!(fits(s, "D1", typed), "{typed} in {rule:?}");
            }
            for typed in bad {
                assert!(!fits(s, "D1", typed), "{typed} in {rule:?}");
            }
            assert!(fits(s, "D1", ""), "a cell can always be emptied");
            assert!(fits(s, "D6", bad[0]), "outside of the rule");
        }
        assert_eq!(told(&mut read, 0), [(rule.test.clone(), "D1:D5".into())]);
        assert!(losses_on_save(s.workbook()).is_empty());
    }
}

#[test]
fn a_formula_counts_from_the_first_cell() {
    let mut s = book();
    add(&mut s, "D2:D10", &formula("=D2>A2"));
    assert!(fits(&mut s, "D2", "3") && !fits(&mut s, "D9", "3"));
    // The formulas of a result count too, and the rule sees the new value of its own cell.
    assert!(fits(&mut s, "D9", "=A9+1") && !fits(&mut s, "D9", "=A9-1"));
}

#[test]
fn what_cannot_be_worked_out_refuses_nothing() {
    for rule in [
        r#"<dataValidation type="colour" sqref="D1"><formula1>1</formula1></dataValidation>"#,
        r#"<dataValidation type="whole" operator="near" sqref="D1"><formula1>1</formula1></dataValidation>"#,
        r#"<dataValidation type="whole" errorStyle="shout" operator="equal" sqref="D1"><formula1>1</formula1></dataValidation>"#,
        r#"<dataValidation type="whole" operator="equal" sqref="D1"><formula1>NOSUCH(1)</formula1></dataValidation>"#,
        r#"<dataValidation type="whole" operator="equal" sqref="D1"/>"#,
        r#"<dataValidation type="list" sqref="D1"><formula1>Missing</formula1></dataValidation>"#,
        r#"<dataValidation type="custom" sqref="D1"><formula1>NOSUCH(D1)</formula1></dataValidation>"#,
    ] {
        let mut s = with(rule);
        assert!(fits(&mut s, "D1", "500"), "{rule}");
        // It stays as it is, also when another rule is made.
        assert!(sheet(&s).contains(rule), "{rule}");
        add(&mut s, "F1", &limit(Kind::Whole, Compare::Greater, "1", ""));
        assert!(sheet(&s).contains(rule), "{rule}");
        assert_eq!(told(&mut s, 0).len(), 2);
    }
}

#[test]
fn a_rule_that_is_not_known_can_be_removed_but_not_changed() {
    let odd = r#"<dataValidation type="colour" sqref="D1"><formula1>1</formula1></dataValidation>"#;
    let mut s = with(odd);
    assert_eq!(told(&mut s, 0), [(EntryTest::Other, "D1".into())]);
    let error = s.change_entry_rule(0, 0, &areas("D1"), &items(&["a"]));
    let error = error.unwrap_err().to_string();
    assert!(error.contains(OTHER_ENTRY_MESSAGE), "{error}");
    s.remove_entry_rules(0, &[0]).unwrap();
    assert!(!sheet(&s).contains("dataValidation"));
    assert!(s.undo());
    assert!(sheet(&s).contains(odd));
}

#[test]
fn validation_and_lists_read_names_at_the_cell_being_checked() {
    let mut wb = book().workbook().clone();
    wb.defined_names.insert("LimitHere".into(), "$B1".into());
    wb.defined_names.insert("Choices".into(), "$A1:$A2".into());
    let mut s = EditSession::from_workbook(wb);
    add(&mut s, "D3:D9", &formula("=D3<LimitHere"));
    add(&mut s, "E3:E9", &source("=Choices"));
    assert!(!fits(&mut s, "D3", "35"));
    assert!(fits(&mut s, "D4", "35"));
    assert_eq!(listed(&mut s, "E3"), ["3", "4"]);
    assert_eq!(listed(&mut s, "E4"), ["4", "5"]);
    put(&mut s, "B4", "20");
    assert!(!fits(&mut s, "D4", "35"));
}

#[test]
fn lists_come_from_the_rule_or_from_cells() {
    let mut s = book();
    for (cell, text) in [("F1", "تفاح"), ("F3", "موز"), ("F4", "007")] {
        put(&mut s, cell, text);
    }
    add(&mut s, "D1", &items(&["Yes", " No ", "", "a \"b\""]));
    add(&mut s, "D2", &source("=$F$1:$F$9"));
    add(
        &mut s,
        "D3",
        &source(&format!("='{ARABIC_NAME}'!$B$2:$B$3")),
    );
    add(&mut s, "D4", &source("=$A$1:$C$1"));
    let mut read = again(&s);
    for s in [&mut s, &mut read] {
        assert_eq!(listed(s, "D1"), ["Yes", "No", "a \"b\""]);
        assert_eq!(listed(s, "D2"), ["تفاح", "موز", "007"]);
        assert_eq!(listed(s, "D3"), ["20", "30"]);
        assert_eq!(listed(s, "D4"), ["1", "10"], "a row works as well");
        assert!(s.entry_list(0, 8, 3).is_none());
        assert!(s.entry_rules(0).unwrap().has_button((0, 3)));
    }
    // The cells are read each time.
    put(&mut s, "F2", "عنب");
    assert_eq!(listed(&mut s, "D2"), ["تفاح", "عنب", "موز", "007"]);
    // Cells do not care for capitals, items of the rule do.
    put(&mut s, "F1", "Apple");
    assert!(fits(&mut s, "D2", "apple"));
    assert!(!fits(&mut s, "D1", "yes"));
}

#[test]
fn a_list_can_wait_for_another_cell() {
    let mut s = book();
    put(&mut s, "F1", "Names");
    add(&mut s, "D1", &source("=INDIRECT($G$1)"));
    let list = s.entry_list(0, 0, 3).unwrap();
    assert!(list.is_unknown && list.items.is_empty());
    assert!(fits(&mut s, "D1", "anything"));
    put(&mut s, "G1", "A1:A3");
    assert_eq!(listed(&mut s, "D1"), ["1", "2", "3"]);
    assert!(!fits(&mut s, "D1", "anything"));
}

#[test]
fn inline_labels_survive_picking_undo_redo_and_xlsx() {
    let mut s = book();
    let labels = ["=1+1", "'نعم", "=A1", "'"];
    add(&mut s, "D1:D4", &items(&labels));
    let mut s = again(&s);
    assert_eq!(listed(&mut s, "D1"), labels);
    for (i, label) in labels.iter().enumerate() {
        let row = i as u32;
        let cell = format!("D{}", row + 1);
        let list = s.entry_list(0, row, 3).unwrap();
        s.pick_entry(0, row, 3, &list.items[i]).unwrap();
        assert_eq!(shown(&s, &cell), *label);
        assert!(s.undo());
        assert_eq!(shown(&s, &cell), "");
        assert!(s.redo());
        assert_eq!(shown(&s, &cell), *label);
    }
    let mut read = again(&s);
    assert_eq!(listed(&mut read, "D1"), labels);
    assert_eq!(misfits(&mut read, "D1:D4"), []);
    for (i, label) in labels.iter().enumerate() {
        let cell = format!("D{}", i + 1);
        assert!(cells::formula(&read, &cell).is_empty());
        assert_eq!(shown(&read, &cell), *label);
    }
}

#[test]
fn picking_gives_the_value_of_the_cell() {
    let mut s = book();
    put(&mut s, "F1", "2026-05-01");
    put(&mut s, "F2", "'007");
    put(&mut s, "F3", "'=x");
    add(&mut s, "D1:D3", &source("=$F$1:$F$3"));
    for row in 0..3 {
        let list = s.entry_list(0, row, 3).unwrap();
        let item = &list.items[row as usize];
        s.pick_entry(0, row, 3, item).unwrap();
        let cell = format!("D{}", row + 1);
        assert_eq!(shown(&s, &cell), item.text);
        assert_eq!(
            cells::value(&s, &cell),
            cells::value(&s, &format!("F{}", row + 1))
        );
        assert!(cells::formula(&s, &cell).is_empty());
    }
    assert_eq!(misfits(&mut s, "D1:D3"), []);
    assert!(s.undo());
    assert_eq!(shown(&s, "D3"), "", "one undo for each pick");
    assert_ne!(shown(&s, "D2"), "");
}

#[test]
fn messages_come_from_the_file() {
    let text = r#"<dataValidation type="whole" errorStyle="warning" operator="greaterThan" allowBlank="1" showInputMessage="1" showErrorMessage="1" errorTitle="خطأ" error="One_x000a_two" promptTitle="Age" prompt="In &lt;years&gt;" sqref="D1:D3"><formula1>17</formula1></dataValidation><dataValidation type="whole" operator="greaterThan" prompt="Not shown" sqref="E1"><formula1>17</formula1></dataValidation>"#;
    let mut s = with(text);
    let rules = s.entry_rules(0).unwrap();
    let hint = rules.hint((1, 3)).unwrap();
    assert_eq!((&*hint.title, &*hint.text), ("Age", "In <years>"));
    assert!(rules.hint((0, 4)).is_none());
    let error = &rules.at((0, 3)).unwrap().rule.error;
    assert_eq!((&*error.title, &*error.text), ("خطأ", "One\ntwo"));
    let severity = |s: &mut EditSession, col| {
        let found = s.check_entry(0, 0, col, "3").unwrap();
        found.unwrap().severity
    };
    assert_eq!(severity(&mut s, 3), Some(Severity::Warning));
    assert_eq!(severity(&mut s, 4), None, "it only counts as wrong");
    // What is written is read again.
    let mut new = limit(Kind::Whole, Compare::Less, "5", "");
    new.hint = Note {
        title: "عنوان".into(),
        text: "First\nsecond \"quoted\" & more".into(),
    };
    new.error = new.hint.clone();
    new.severity = Severity::Information;
    add(&mut s, "F1", &new);
    let read = again(&s).entry_rules(0).unwrap();
    assert_eq!(read.at((0, 5)).unwrap().rule, new);
    // A sheet can have all of its hints off.
    let off = list(text).replace("count=", r#"disablePrompts="1" count="#);
    let mut s = open(&Package::new().after(SALES, "</sheetData>", &off));
    assert!(s.entry_rules(0).unwrap().hint((1, 3)).is_none());
}

/// An open document can only turn off each hint, and not all of a sheet at once.
#[test]
fn hints_that_a_sheet_has_off_stay_off_in_an_open_document() {
    let text = r#"<dataValidation type="whole" operator="equal" showInputMessage="1" showErrorMessage="1" prompt="Type one." sqref="D2"><formula1>1</formula1></dataValidation>"#;
    let shown = list(text);
    let off = shown.replace("count=", r#"disablePrompts="1" count="#);
    for (rules, is_off) in [(shown, false), (off, true)] {
        let s = open(&Package::new().after(SALES, "</sheetData>", &rules));
        for (name, bytes) in [
            ("a.ods", jadawel_core::write_ods(s.workbook()).unwrap()),
            ("a.fods", jadawel_core::write_fods(s.workbook()).unwrap()),
        ] {
            let mut read = opened(&bytes, name);
            let rules = read.entry_rules(0).unwrap();
            assert_eq!(rules.hint((1, 3)).is_none(), is_off, "{name}");
            // The text is still there, and so are the limit and its message.
            let rule = &rules.at((1, 3)).unwrap().rule;
            assert_eq!(rule.hint.text, "Type one.", "{name}");
            assert!(rule.shows_error, "{name}");
        }
    }
}

#[test]
fn list_alerts_and_hidden_buttons_round_trip() {
    for severity in [Severity::Stop, Severity::Warning, Severity::Information] {
        let mut s = book();
        let mut rule = items(&["المبيعات", "Support"]);
        rule.has_button = false;
        rule.severity = severity;
        rule.hint.text = "اختر القسم".into();
        rule.error.title = "قسم غير معروف".into();
        rule.error.text = "Choose a department".into();
        add(&mut s, "D1:D3", &rule);
        let mut read = again(&s);
        let rules = read.entry_rules(0).unwrap();
        assert_eq!(rules.hint((1, 3)), Some(&rule.hint));
        assert_eq!(rules.at((1, 3)).unwrap().rule, rule);
        assert!(!rules.has_button((1, 3)));
        assert_eq!(listed(&mut read, "D2"), ["المبيعات", "Support"]);
        assert!(fits(&mut read, "D2", "المبيعات"));
        let wrong = read.check_entry(0, 1, 3, "Other").unwrap().unwrap();
        assert_eq!(wrong.severity, Some(severity));
    }
}

#[test]
fn a_rule_may_be_nothing_but_a_hint() {
    let mut s = book();
    let mut hint = rule(EntryTest::Any);
    assert!(refused(&mut s, "D1", &hint).contains(NOTHING_MESSAGE));
    hint.hint.text = "In kilograms".into();
    add(&mut s, "D1", &hint);
    let mut read = again(&s);
    assert!(fits(&mut read, "D1", "anything"));
    assert!(read.entry_rules(0).unwrap().hint((0, 3)).is_some());
}

#[test]
fn wrong_input_is_named_and_changes_nothing() {
    let long = "x".repeat(300);
    let title = |title: &str| {
        let mut rule = items(&["a"]);
        rule.error.title = title.into();
        rule
    };
    let hint = |text: &str| {
        let mut rule = items(&["a"]);
        rule.hint.text = text.into();
        rule
    };
    let whole = |one: &str, two: &str| limit(Kind::Whole, Compare::Between, one, two);
    let mut s = book();
    for (rule, message) in [
        (whole("", "5"), NO_VALUE_MESSAGE),
        (whole("few", "5"), NO_NUMBER_MESSAGE),
        (whole("5", "1"), ORDER_MESSAGE),
        (
            limit(Kind::Date, Compare::Less, "later", ""),
            NO_DATE_MESSAGE,
        ),
        (
            limit(Kind::Time, Compare::Less, "noon", ""),
            NO_TIME_MESSAGE,
        ),
        (items(&["", " "]), NO_ITEMS_MESSAGE),
        (formula(&long_formula(250)), FORMULA_LENGTH_MESSAGE),
        (
            limit(Kind::Whole, Compare::Less, &long_formula(250), ""),
            FORMULA_LENGTH_MESSAGE,
        ),
        (source(&long_formula(250)), FORMULA_LENGTH_MESSAGE),
        (items(&[&long]), ITEMS_LENGTH_MESSAGE),
        (source("=$A$1:$B$2"), LIST_SHAPE_MESSAGE),
        (source("=1+1"), LIST_CELLS_MESSAGE),
        (formula("={1,2}"), FORMULA_MESSAGE),
        (title(&long), TITLE_LENGTH_MESSAGE),
        (hint(&long), HINT_LENGTH_MESSAGE),
    ] {
        let error = refused(&mut s, "D1", &rule);
        assert!(error.contains(message), "{error} for {rule:?}");
    }
}

#[test]
fn a_new_rule_takes_the_place_of_the_old_one_in_its_cells() {
    let first = r#"<dataValidation type="whole" operator="greaterThan" sqref="D1:D10"><formula1>D1</formula1></dataValidation>"#;
    let other =
        r#"<dataValidation  type='list'  sqref="F1"><formula1>"a, b"</formula1></dataValidation>"#;
    let mut s = with(&format!("{first}{other}"));
    let before = saved(&s);
    add(&mut s, "D4:D5", &items(&["x"]));
    let mut said = told(&mut s, 0);
    said.sort_by_key(|(_, cells)| cells.clone());
    let cells: Vec<&str> = said.iter().map(|(_, cells)| &**cells).collect();
    assert_eq!(cells, ["D1:D3, D6:D10", "D4:D5", "F1"]);
    let xml = sheet(&s);
    assert!(xml.contains(other), "the other rule is not written again");
    assert!(xml.contains(r#"<dataValidations count="3">"#), "{xml}");
    assert!(!xml.contains("jadawel-new"), "{xml}");
    assert!(s.undo());
    assert!(before == saved(&s));
    assert!(s.redo());
    // Changing a rule keeps the others, and its cells can go to other places.
    let id = |s: &mut EditSession, at| s.entry_rules(0).unwrap().at(at).unwrap().id;
    let five = id(&mut s, (4, 3));
    s.change_entry_rule(0, five, &areas("E1:E2"), &items(&["y"]))
        .unwrap();
    assert!(s.entry_rules(0).unwrap().at((4, 3)).is_none());
    assert_eq!(listed(&mut s, "E2"), ["y"]);
    assert!(sheet(&s).contains(other));
    // Clearing cells leaves the rest of the rule.
    assert!(s.clear_entry_rules(0, &[at("D1:E1")]).unwrap());
    assert!(!s.clear_entry_rules(0, &[at("K1:K9")]).unwrap());
    assert!(s.entry_rules(0).unwrap().at((1, 4)).is_some());
    assert!(s.entry_rules(0).unwrap().at((0, 4)).is_none());
}

#[test]
fn a_formula_follows_when_the_first_cell_changes() {
    let mut s = book();
    add(&mut s, "D2:D5", &formula("=D2>A2"));
    s.change_entry_rule(0, 0, &areas("D4:D9"), &formula("=D2>A2+1"))
        .unwrap();
    assert_eq!(
        told(&mut s, 0),
        [(formula("=D4>A4+1").test, "D4:D9".into())]
    );
}

#[test]
fn a_rule_in_the_newer_form_keeps_it() {
    let newer = format!(
        r#"<extLst><ext uri="{{CCE6A557-97BC-4b89-ADB6-D9C93CAAB3DF}}" xmlns:x14="{X14}"><x14:dataValidations count="1" xmlns:xm="{XM}"><x14:dataValidation type="list" allowBlank="1" showErrorMessage="1"><x14:formula1><xm:f>'{ARABIC_NAME}'!$A$1:$A$2</xm:f></x14:formula1><xm:sqref>D1:D3</xm:sqref></x14:dataValidation></x14:dataValidations></ext></extLst>"#
    );
    let mut s = open(&Package::new().after(SALES, "</sheetData>", &newer));
    assert!(sheet(&s).contains(&newer), "nobody touched it");
    assert_eq!(listed(&mut s, "D1"), ["1", "2"]);
    assert!(!fits(&mut s, "D1", "3"));
    add(&mut s, "F1", &items(&["a"]));
    assert!(sheet(&s).contains(&newer), "nor is it touched now");
    let at_d1 = s.entry_rules(0).unwrap().at((0, 3)).unwrap().id;
    let new = source(&format!("='{ARABIC_NAME}'!$A$1:$A$5"));
    s.change_entry_rule(0, at_d1, &areas("D1:D3"), &new)
        .unwrap();
    let xml = sheet(&s);
    assert!(
        xml.contains(&format!(
            "<x14:formula1><xm:f>'{ARABIC_NAME}'!$A$1:$A$5</xm:f></x14:formula1><xm:sqref>D1:D3</xm:sqref>"
        )),
        "{xml}"
    );
    assert_eq!(listed(&mut again(&s), "D1").len(), 5);
}

#[test]
fn rules_go_along_with_copied_and_filled_cells() {
    let mut s = book();
    add(&mut s, "D1", &items(&["x", "y"]));
    add(&mut s, "E1:E2", &formula("=E1>A1"));
    let clip = copy(&s, "D1:E1");
    paste(&mut s, "D5", &clip);
    let rules = s.entry_rules(0).unwrap();
    assert_eq!(rules.rules().count(), 2, "the same rule is not there twice");
    assert_eq!(rules.at((4, 3)).unwrap().id, rules.at((0, 3)).unwrap().id);
    assert!(fits(&mut s, "E5", "6") && !fits(&mut s, "E5", "5"));
    s.fill_range(0, 0, 3, 3, 3, FillDirection::Down).unwrap();
    assert_eq!(listed(&mut s, "D4"), ["x", "y"]);
    // A cell without a rule does not take the list away, and neither do values alone.
    let plain = copy(&s, "A1");
    paste(&mut s, "D5", &plain);
    assert_eq!(listed(&mut s, "D5"), ["x", "y"]);
    s.paste(0, at("H1"), &clip, PasteMode::Values).unwrap();
    assert!(s.entry_rules(0).unwrap().at((0, 7)).is_none());
    // On another sheet.
    s.paste(1, at("D1"), &clip, PasteMode::All).unwrap();
    assert_eq!(told(&mut s, 1).len(), 2);
    let text = Package::read(&saved(&s)).text(ARABIC).to_owned();
    assert!(text.contains(r#"<dataValidations count="2">"#), "{text}");
    assert_eq!(told(&mut again(&s), 1), told(&mut s, 1));
}

/// `D1<>"xxx"` with this many letters, which is six characters more.
fn long_formula(letters: usize) -> String {
    format!("=D1<>\"{}\"", "x".repeat(letters))
}

#[test]
fn a_formula_can_have_255_characters() {
    let mut s = book();
    add(&mut s, "D1", &formula(&long_formula(249)));
    assert_eq!(told(&mut again(&s), 0).len(), 1);
    // On another sheet the copy is written for its own first cell. For D10 it is longer.
    let clip = copy(&s, "D1");
    for (cell, left) in [("D10", 1), ("D9", 0)] {
        let report = s.paste(1, at(cell), &clip, PasteMode::All).unwrap();
        assert_eq!(report.entries_left, left, "{cell}");
        assert_eq!(told(&mut s, 1).len(), 1 - left);
    }
}

const QUOTED: &str = r#"<dataValidation type="list" allowBlank="1" showErrorMessage="1" sqref="D1:D3"><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x12ac="http://schemas.microsoft.com/office/spreadsheetml/2011/1/ac"><mc:Choice Requires="x12ac"><x12ac:list>Yes,"No, thanks"</x12ac:list></mc:Choice><mc:Fallback><formula1>"Yes,No, thanks"</formula1></mc:Fallback></mc:AlternateContent></dataValidation>"#;

#[test]
fn items_with_commas_are_read_and_copied() {
    let other = QUOTED.replace("D1:D3", "E1:E3").replace("Yes", "Later");
    let whole = |s: &EditSession| {
        let text = sheet(s);
        let count = |part: &str| text.matches(part).count();
        assert_eq!(count("<x12ac:list>"), count("<dataValidation "), "{text}");
        assert_eq!(count("Requires=\"x12ac\""), count("<mc:Fallback>"));
    };
    for by_fill in [false, true] {
        let mut s = with(&format!("{QUOTED}{other}"));
        assert_eq!(listed(&mut s, "D1"), ["Yes", "No, thanks"]);
        assert!(fits(&mut s, "D1", "No, thanks") && !fits(&mut s, "D1", "No"));
        if by_fill {
            s.fill_range(0, 0, 3, 5, 4, FillDirection::Down).unwrap();
        } else {
            let clip = copy(&s, "D1:E1");
            assert_eq!(paste(&mut s, "F1", &clip).entries_left, 0);
        }
        for s in [&mut again(&s), &mut s] {
            whole(s);
            for cell in ["D1", "D3", if by_fill { "D6" } else { "F1" }] {
                assert_eq!(listed(s, cell), ["Yes", "No, thanks"], "{cell}");
            }
            for cell in ["E1", if by_fill { "E6" } else { "G1" }] {
                assert_eq!(listed(s, cell), ["Later", "No, thanks"], "{cell}");
            }
        }
        // Nobody touched the other sheet or these rules, and so nothing else is written.
        assert!(sheet(&with(QUOTED)).contains(QUOTED));
        // It can be changed, and new ones can have commas too.
        let mut new = items(&["Yes", "No, thanks", "5\" pipe"]);
        new.hint.text = "Pick".into();
        let rules = told(&mut s, 0);
        let id = rules.iter().position(|(_, cells)| cells.starts_with("D1"));
        s.change_entry_rule(0, id.unwrap(), &areas("D1:D2"), &new)
            .unwrap();
        assert_eq!(
            listed(&mut again(&s), "D2"),
            ["Yes", "No, thanks", "5\" pipe"]
        );
        add(&mut s, "H1", &items(&["a,b"]));
        assert_eq!(listed(&mut again(&s), "H1"), ["a,b"]);
    }
}

#[test]
fn a_rule_with_unknown_parts_is_never_emptied() {
    let odd = r#"<dataValidation type="list" sqref="D1:D3"><x:new xmlns:x="urn:x">a</x:new></dataValidation>"#;
    let two = odd.replace("D1:D3", "E1:E3").replace(">a<", ">b<");
    let known =
        r#"<dataValidation type="list" sqref="F1"><formula1>"x"</formula1></dataValidation>"#;
    let mut s = with(&format!("{odd}{two}{known}"));
    let clip = copy(&s, "D1:E1");
    assert_eq!(paste(&mut s, "F1", &clip).entries_left, 2);
    let text = sheet(&s);
    for rule in [odd, &two, known] {
        assert!(text.contains(rule), "{text}");
    }
    s.fill_range(0, 0, 3, 5, 4, FillDirection::Down).unwrap();
    let text = sheet(&s);
    assert!(text.contains(odd) && text.contains(&two), "{text}");
}

#[test]
fn a_known_rule_with_an_unknown_part_works_but_is_not_edited() {
    let odd = r#"<dataValidation type="list" showErrorMessage="1" sqref="D1:D3"><formula1>"x"</formula1><x:new xmlns:x="urn:x">a</x:new></dataValidation>"#;
    let mut s = with(odd);
    assert!(fits(&mut s, "D1", "x") && !fits(&mut s, "D1", "y"));
    let error = s.change_entry_rule(0, 0, &areas("D1:D3"), &items(&["y"]));
    let error = error.unwrap_err().to_string();
    assert!(error.contains(OTHER_ENTRY_MESSAGE), "{error}");
    let clip = copy(&s, "D1");
    assert_eq!(paste(&mut s, "F1", &clip).entries_left, 1);
    assert!(sheet(&s).contains(odd));
}

#[test]
fn a_rule_that_gives_an_error_refuses_nothing() {
    let mut s = book();
    put(&mut s, "G2", "text");
    add(&mut s, "D1", &formula("=1/$G$1>0"));
    add(
        &mut s,
        "D2",
        &limit(Kind::Whole, Compare::Less, "=$G$2", ""),
    );
    add(
        &mut s,
        "D3",
        &limit(Kind::Whole, Compare::Less, "=1/$G$1", ""),
    );
    for cell in ["D1", "D2", "D3"] {
        assert!(fits(&mut s, cell, "5"), "{cell}");
    }
    put(&mut s, "G1", "-1");
    put(&mut s, "G2", "3");
    for cell in ["D1", "D2", "D3"] {
        assert!(!fits(&mut s, cell, "5"), "{cell}");
    }
}

#[test]
fn many_blanks_or_warnings_hide_no_wrong_value() {
    let mut must = items(&["x"]);
    must.allows_blank = false;
    let mut s = book();
    add(&mut s, "D1:D6000", &must);
    let tried = s.try_entries(0, |s| {
        s.set_cell_input(0, 5_001, 3, "wrong")?;
        Ok(vec![at("D1:D5002")])
    });
    let tried = tried.unwrap();
    let rows: Vec<u32> = tried.cells.iter().map(|cell| cell.row).collect();
    assert!(!tried.is_cut);
    assert_eq!(rows, [5_001]);

    // Behind more warnings than are counted, there is one that refuses.
    let mut s = book();
    let mut warns = items(&["x"]);
    warns.severity = Severity::Warning;
    add(&mut s, "D1:D5005", &warns);
    add(&mut s, "D5006", &items(&["x"]));
    put(&mut s, "G1", "y");
    let clip = copy(&s, "G1");
    let tried = s.try_entries(0, |s| {
        s.paste(0, at("D1:D5006"), &clip, PasteMode::Values)?;
        Ok(vec![at("D1:D5006")])
    });
    let tried = tried.unwrap();
    assert!(tried.is_cut);
    let last = tried.cells.last().unwrap();
    assert_eq!((last.row, last.severity), (5_005, Some(Severity::Stop)));
}

#[test]
fn an_edit_can_be_tried_first() {
    let mut s = book();
    add(&mut s, "D1:D9", &limit(Kind::Whole, Compare::Less, "4", ""));
    let before = saved(&s);
    let clip = copy(&s, "A1:A6");
    let found = s.try_entries(0, |s| {
        s.paste(0, at("D1"), &clip, PasteMode::All)?;
        Ok(vec![at("D1:D6")])
    });
    let found = found.unwrap();
    let rows: Vec<u32> = found.cells.iter().map(|cell| cell.row).collect();
    assert_eq!(rows, [3, 4, 5]);
    assert_eq!(found.cells[0].severity, Some(Severity::Stop));
    assert!(before == saved(&s) && s.undo(), "nothing was pasted");
    assert!(!s.can_undo());
}

#[test]
fn wrong_values_are_found() {
    let mut s = book();
    add(
        &mut s,
        "A1:A1048576",
        &limit(Kind::Whole, Compare::Between, "2", "8"),
    );
    let mut must = items(&["x"]);
    must.allows_blank = false;
    add(&mut s, "D9:D1048576", &must);
    assert_eq!(
        misfits(&mut s, "A1:XFD1048576"),
        [(1, 1), (9, 1), (9, 4), (10, 1), (10, 4)]
    );
    assert_eq!(misfits(&mut s, "A1:A5"), [(1, 1)]);
}

#[test]
fn rules_follow_rows_and_copies_of_the_sheet() {
    let mut s = book();
    add(&mut s, "D2:D5", &source("=$A$2:$A$4"));
    s.insert_rows(0, 0, 2).unwrap();
    assert_eq!(
        told(&mut s, 0),
        [(source("=$A$4:$A$6").test, "D4:D7".into())]
    );
    s.delete_rows(0, 4, 1).unwrap();
    assert_eq!(
        told(&mut s, 0),
        [(source("=$A$4:$A$5").test, "D4:D6".into())]
    );
    assert!(losses_on_save(s.workbook()).is_empty());
    let read = told(&mut again(&s), 0);
    assert_eq!(read, told(&mut s, 0));
}

#[test]
fn a_new_workbook_can_have_rules() {
    let mut s = EditSession::new_blank(true);
    add(&mut s, "A1:A3", &items(&["نعم", "لا"]));
    assert_eq!(listed(&mut s, "A2"), ["نعم", "لا"]);
    let package = Package::read(&saved(&s));
    let text = package.text(SALES);
    assert!(text.contains(MAIN) && text.contains(r#"<formula1>"نعم,لا"</formula1>"#));
    assert_eq!(listed(&mut again(&s), "A2"), ["نعم", "لا"]);
}

#[test]
fn validation_borrows_the_large_sheet_and_reverts_each_trial() {
    use jadawel_core::model::{Cell, CellValue, Sheet};
    let mut s = book();
    add(&mut s, "D1:D4", &items(&["yes"]));
    put(&mut s, "D1", "no");
    let mut wb = s.workbook().clone();
    let mut other = Sheet::new("Large");
    use std::sync::Arc;
    for row in 0..700 {
        other.set_cell(
            row,
            0,
            Cell {
                value: CellValue::text("x".repeat(30_000)),
                ..Cell::default()
            },
        );
    }
    let CellValue::Text(sample) = other.cells[&(350, 0)].value.clone() else {
        unreachable!()
    };
    wb.sheets.push(other);
    let mut s = EditSession::from_workbook(wb);
    let clip = copy(&s, "D1");
    let references = Arc::strong_count(&sample);
    for _ in 0..4 {
        assert!(s.check_entry(0, 1, 3, "no").unwrap().is_some());
        assert!(s.check_entry(0, 1, 3, "yes").unwrap().is_none());
    }
    for fill in [true, false] {
        let found = s
            .try_entries(0, |trial| {
                if fill {
                    trial.fill_range(0, 0, 3, 3, 3, FillDirection::Down)?;
                } else {
                    trial.paste(0, at("D2:D4"), &clip, PasteMode::Values)?;
                }
                // A clone of the other sheet retains at least one more reference.
                assert_eq!(Arc::strong_count(&sample), references);
                Ok(vec![at("D1:D4")])
            })
            .unwrap();
        assert_eq!(found.cells.len(), 3);
        assert_eq!(Arc::strong_count(&sample), references);
        assert_eq!(s.revision(), 0);
        assert!(!s.can_undo());
        for row in 1..4 {
            assert!(s.workbook().sheets[0].get_cell(row, 3).is_none());
        }
    }
}

#[test]
fn a_structural_edit_reports_a_validation_formula_that_no_longer_fits() {
    for rows in [true, false] {
        let mut s = book();
        add(&mut s, "D1", &formula(&long_formula(249)));
        if rows {
            s.insert_rows(0, 0, 9).unwrap();
        } else {
            s.insert_cols(0, 0, 23).unwrap();
        }
        assert!(!losses_on_save(s.workbook()).is_empty());
        assert!(told(&mut s, 0).is_empty());
        assert!(s.undo());
        assert_eq!(told(&mut s, 0).len(), 1);
    }
}

#[test]
fn ignore_blank_opens_a_named_list_but_not_a_direct_range() {
    let mut wb = book().workbook().clone();
    wb.defined_names
        .insert("Choices".into(), "$F$1:$F$3".into());
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "F1", "Yes");
    put(&mut s, "F3", "No");
    let mut named = source("=Choices");
    named.allows_blank = true;
    add(&mut s, "D1", &named);
    named.allows_blank = false;
    add(&mut s, "D2", &named);
    let mut direct = source("=$F$1:$F$3");
    direct.allows_blank = true;
    add(&mut s, "D3", &direct);
    assert!(fits(&mut s, "D1", "Other"));
    assert!(!fits(&mut s, "D2", "Other"));
    assert!(!fits(&mut s, "D3", "Other"));
    assert_eq!(listed(&mut s, "D1"), ["Yes", "No"]);
    put(&mut s, "F2", "Maybe");
    assert!(!fits(&mut s, "D1", "Other"));
}

fn opened(bytes: &[u8], name: &str) -> EditSession {
    let mut s = EditSession::open(bytes, Some(name), &Default::default()).unwrap();
    s.set_region(Region {
        has_decimal_comma: Some(false),
        ..Default::default()
    });
    s
}

/// The rules with everything that they say.
fn all(s: &mut EditSession, sheet: usize) -> Vec<(EntryRule, String)> {
    let rules = s.entry_rules(sheet).unwrap();
    let rules = rules.rules();
    rules
        .map(|info| (info.rule.clone(), rule_areas_text(&info.areas)))
        .collect()
}

/// A list can come from cells that a formula or a name finds, and follows them.
#[test]
fn lists_follow_names_and_formulas_that_find_their_cells() {
    let mut s = book();
    put(&mut s, "F1", "=SEQUENCE(3)");
    put(&mut s, "G1", "B2:B4");
    let found = "INDEX(Sales!$A$1:$B$3,0,COUNT(Sales!$G$2:$G$9))";
    for (name, formula) in [
        ("Counted", "OFFSET(Sales!$A$1,0,0,COUNT(Sales!$G$2:$G$9),1)"),
        ("Found", found),
        ("Spill", "Sales!$F$1#"),
    ] {
        s.set_name(None, None, name, formula, "").unwrap();
    }
    put(&mut s, "G2", "1");
    put(&mut s, "G3", "1");
    let cases: [(&str, &str, &[&str]); 8] = [
        ("D1", "=$F$1#", &["1", "2", "3"]),
        ("D2", "=Counted", &["1", "2"]),
        ("D3", "=Found", &["10", "20", "30"]),
        ("D4", "=Spill", &["1", "2", "3"]),
        ("D5", "=INDIRECT($G$1)", &["20", "30", "40"]),
        ("D6", "=INDEX($A$1:$B$3,0,2)", &["10", "20", "30"]),
        ("D7", "=OFFSET($B$1,1,0,2,1)", &["20", "30"]),
        (
            "D8",
            "=IF(COUNT($G$2:$G$9)>0,$A$1:$A$2,$B$1:$B$2)",
            &["1", "2"],
        ),
    ];
    for (cell, formula, _) in cases {
        add(&mut s, cell, &source(formula));
    }
    let mut read = again(&s);
    for s in [&mut s, &mut read] {
        for (cell, formula, expected) in cases {
            assert_eq!(listed(s, cell), expected, "{formula}");
            assert!(fits(s, cell, expected[0]), "{formula}");
            assert!(!fits(s, cell, "77"), "{formula}");
        }
        let told = told(s, 0);
        for (at, (_, formula, _)) in cases.iter().enumerate() {
            let source = ListSource::Cells((*formula).to_owned());
            assert_eq!(told[at].0, EntryTest::List(source));
        }
        // Another count, another place and a longer spill.
        put(s, "G3", "");
        put(s, "G1", "A9:A10");
        put(s, "F1", "=SEQUENCE(4)");
        assert_eq!(listed(s, "D2"), ["1"]);
        assert_eq!(listed(s, "D3"), ["1", "2", "3"]);
        assert_eq!(listed(s, "D5"), ["9", "10"]);
        assert_eq!(listed(s, "D1"), ["1", "2", "3", "4"]);
        assert_eq!(listed(s, "D4"), ["1", "2", "3", "4"]);
    }
}

#[test]
fn formulas_of_rules_find_cells_too() {
    let mut s = book();
    put(&mut s, "F1", "=SEQUENCE(3)");
    put(&mut s, "G1", "B2:B4");
    for (cell, rule, good, bad) in [
        ("D1", formula("=COUNTIF(INDIRECT($G$1),D1)>0"), "30", "50"),
        ("D2", formula("=D2<=MAX($F$1#)"), "3", "4"),
        (
            "D3",
            limit(Kind::Whole, Compare::LessOrEqual, "=SUM($F$1#)", ""),
            "6",
            "7",
        ),
        (
            "D4",
            limit(
                Kind::Decimal,
                Compare::Between,
                "=INDEX($A$1:$A$10,2)",
                "=OFFSET($A$1,4,0)",
            ),
            "5",
            "5.5",
        ),
    ] {
        add(&mut s, cell, &rule);
        assert!(fits(&mut s, cell, good), "{good} in {cell}");
        assert!(!fits(&mut s, cell, bad), "{bad} in {cell}");
    }
    let mut read = again(&s);
    assert_eq!(told(&mut read, 0), told(&mut s, 0));
    assert!(fits(&mut read, "D1", "30") && !fits(&mut read, "D1", "50"));
}

/// An OpenDocument file says the same with other words.
#[test]
fn rules_survive_an_open_document() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let mut s = book();
    put(&mut s, "F1", "=SEQUENCE(3)");
    let away = format!("='{ARABIC_NAME}'!$B$2:$B$3");
    let mut spoken = limit(Kind::Whole, Compare::Between, "1", "10");
    spoken.hint = Note {
        title: "Count".into(),
        text: "From  1\nto 10".into(),
    };
    spoken.error = Note {
        title: "عدد & \"كلمة\"".into(),
        text: "<no>".into(),
    };
    spoken.severity = Severity::Warning;
    spoken.allows_blank = false;
    let mut quiet = items(&["a", "b \"c\"", "3"]);
    quiet.has_button = false;
    quiet.shows_error = false;
    quiet.shows_hint = false;
    let mut told_only = rule(EntryTest::Any);
    told_only.hint.text = "Type the name.".into();
    let mut informs = items(&["Tea, green", "Mint"]);
    informs.severity = Severity::Information;
    for (cells, rule) in [
        ("H1:H3", spoken),
        ("H4", quiet),
        ("J5:K6", told_only),
        ("H7", informs),
        ("H8", source("=$B$1:$B$3")),
        ("H9", source(&away)),
        ("H10", source("=$F$1#")),
        ("H11", source("=INDIRECT(\"A\"&1&\":A3\")")),
        ("I2:I10", formula("=I2>A2")),
        (
            "I11",
            limit(Kind::Decimal, Compare::NotBetween, "0.5", "=$A$2"),
        ),
        (
            "I12",
            limit(Kind::Date, Compare::GreaterOrEqual, "2026-01-01", ""),
        ),
        ("I13", limit(Kind::Time, Compare::Less, "12:00", "")),
        ("I14", limit(Kind::Length, Compare::LessOrEqual, "4", "")),
        (
            "I15",
            limit(Kind::Length, Compare::Between, "=MIN($A$1,2)", "4"),
        ),
        ("I16", limit(Kind::Whole, Compare::NotEqual, "7", "")),
        ("I17", limit(Kind::Whole, Compare::Equal, "7", "")),
        ("I18", limit(Kind::Whole, Compare::Greater, "7", "")),
        // A whole column, and cells that are apart.
        ("L1:L1048576", limit(Kind::Whole, Compare::Greater, "0", "")),
        ("N2:N3 P2:P3", items(&["Yes", "No"])),
    ] {
        add(&mut s, cells, &rule);
    }
    // Under merged cells, beside a value, and on a sheet of its own.
    s.merge_cells(0, 1, 7, 2, 7).unwrap();
    put(&mut s, "I3", "9");
    s.add_entry_rule(1, &areas("A1:A3"), &items(&["نعم", "لا"]))
        .unwrap();
    let mut expected = all(&mut s, 0);
    expected.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(expected.len(), 19);
    let lost = |s: &EditSession| ods_omissions(s.workbook()).contains(&LossKind::DataValidation);
    assert!(!lost(&s));
    for (name, bytes) in [
        ("a.ods", jadawel_core::write_ods(s.workbook()).unwrap()),
        ("a.fods", jadawel_core::write_fods(s.workbook()).unwrap()),
    ] {
        assert!(bytes.len() < 200_000, "a column is not a million cells");
        let mut read = opened(&bytes, name);
        let mut found = all(&mut read, 0);
        found.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(found, expected, "{name}");
        assert_eq!(told(&mut read, 1), told(&mut s, 1));
        assert_eq!(listed(&mut read, "H8"), ["10", "20", "30"]);
        assert_eq!(listed(&mut read, "H9"), ["20", "30"]);
        assert!(!fits(&mut read, "I9", "3") && fits(&mut read, "I9", "10"));
        assert!(!lost(&read));
        // And from there to an Excel file.
        let mut excel = opened(&saved(&read), "b.xlsx");
        let mut found = all(&mut excel, 0);
        found.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(found, expected, "{name} to Excel");
    }
}

/// The words that LibreOffice writes, and some that no Excel file has.
#[test]
fn rules_of_other_programs_are_read() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let rule = |name: usize, condition: &str, rest: &str| {
        let condition = condition.replace('"', "&quot;").replace('<', "&lt;");
        format!(
            r#"<table:content-validation table:name="val{name}" table:condition="{condition}" table:base-cell-address="One.A1" {rest}/>"#
        )
    };
    let conditions = [
        r#"of:cell-content-is-in-list("Tea";"Mint; green")"#,
        "of:cell-content-is-in-list([.$C$1:.$C$2])",
        "of:cell-content-is-whole-number() and cell-content-is-between(1,[.C1])",
        "of:cell-content-is-decimal-number() and cell-content()<=2.5",
        "cell-content-text-length()=3",
        "of:is-true-formula([.A1]>IF(1;2;3))",
        // Each cell that is odd here has a rule with no counterpart.
        "of:cell-content-is-whole-number()",
        "of:something-else()",
    ];
    let rules: String = (conditions.iter().enumerate())
        .map(|(at, condition)| rule(at, condition, r#"table:allow-empty-cell="false""#))
        .collect();
    let rows: String = (0..conditions.len())
        .map(|at| {
            format!(
                r#"<table:table-row><table:table-cell table:content-validation-name="val{at}"/><table:table-cell/><table:table-cell office:value-type="float" office:value="{}"/></table:table-row>"#,
                at + 3
            )
        })
        .collect();
    let xml = format!(
        r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet><table:content-validations>{rules}</table:content-validations><table:table table:name="One">{rows}</table:table></office:spreadsheet></office:body></office:document>"#
    );
    let mut s = opened(xml.as_bytes(), "other.fods");
    let blank = |mut rule: EntryRule| {
        rule.allows_blank = false;
        (rule.shows_hint, rule.shows_error) = (false, false);
        rule
    };
    let expected = [
        blank(items(&["Tea", "Mint; green"])),
        blank(source("=$C$1:$C$2")),
        // The formulas count from the base cell, which is not the one with the rule.
        blank(limit(Kind::Whole, Compare::Between, "1", "=C3")),
        blank(limit(Kind::Decimal, Compare::LessOrEqual, "2.5", "")),
        blank(limit(Kind::Length, Compare::Equal, "3", "")),
        blank(formula("=A6>IF(1,2,3)")),
    ];
    let found = all(&mut s, 0);
    assert_eq!(found.len(), expected.len());
    for (at, (found, expected)) in found.iter().zip(expected).enumerate() {
        assert_eq!(found.0, expected, "{}", conditions[at]);
        assert_eq!(found.1, format!("A{}", at + 1));
    }
    assert_eq!(listed(&mut s, "A2"), ["3", "4"]);
    // What could not be read is named.
    assert!(ods_omissions(s.workbook()).contains(&LossKind::DataValidation));
}

#[test]
fn a_rule_that_no_open_document_has_is_named() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let lost = |s: &EditSession| ods_omissions(s.workbook()).contains(&LossKind::DataValidation);
    let odd = r#"<dataValidation type="colour" sqref="D1"><formula1>1</formula1></dataValidation>"#;
    let mut s = with(odd);
    assert!(lost(&s));
    s.remove_entry_rules(0, &[0]).unwrap();
    assert!(!lost(&s));
    let known = r#"<dataValidation type="whole" operator="equal" sqref="D1"><formula1>1</formula1></dataValidation>"#;
    assert!(!lost(&with(known)));
}
