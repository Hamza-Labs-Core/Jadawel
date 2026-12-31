// SPDX-License-Identifier: MPL-2.0
//! The parts of a pivot table one by one: how its values are shown, the fields that a formula
//! makes, and the slicers that filter several of them together.
mod package;

use jadawel_core::edit::{
    pivot_functions, pivot_show_ways, PivotBase, PivotItem, PivotItemKind, PivotMeasureSetup,
    PivotSetup, CALCULATED_USED_MESSAGE, SLICER_MESSAGE, TIMELINE_MESSAGE,
};
use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
use jadawel_core::model::MergedRange;
use jadawel_core::{
    write_ods, write_xlsx, CalculatedField, CellValue, EditSession, SecurityLimits, SlicerCard,
    StylePatch, TimelineLevel, CALCULATED_FORMULA_MESSAGE, CALCULATED_NAME_MESSAGE,
};
use package::Package;

const RANGE: MergedRange = MergedRange {
    start_row: 0,
    start_col: 0,
    end_row: 3,
    end_col: 3,
};
const TABLE: &str = "xl/pivotTables/pivotTable1.xml";
const CACHE: &str = "xl/pivotCache/pivotCacheDefinition1.xml";

/// East sold 90 for 30, and West 10 for 2.
fn sales() -> EditSession {
    let mut e = EditSession::new_blank(false);
    let rows = [
        ["Date", "Region", "Sales", "Unit Cost"],
        ["45292", "East", "30", "10"],
        ["45293", "West", "10", "2"],
        ["45323", "East", "60", "20"],
    ];
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            e.set_cell_input(0, r as u32, c as u32, text).unwrap();
        }
    }
    e
}

fn report(command: &str) -> EditSession {
    let mut e = sales();
    e.create_pivot(0, RANGE, command, false).unwrap();
    e
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("report.xlsx"), &SecurityLimits::default()).unwrap()
}

fn file_of(e: &EditSession) -> Package {
    Package::read_all(&write_xlsx(e.workbook()).unwrap())
}

fn reopened(e: &EditSession) -> EditSession {
    open(&write_xlsx(e.workbook()).unwrap())
}

/// The numbers of one column of a report from the top. A blank cell is `None`.
fn numbers(e: &EditSession, sheet: usize, column: u32) -> Vec<Option<f64>> {
    let sheet = &e.workbook().sheets[sheet];
    let last = sheet.cells.keys().map(|at| at.0).max().unwrap();
    let number = |r: u32| match &sheet.get_cell(r, column)?.value {
        CellValue::Number(n) => Some((n * 1e6).round() / 1e6),
        _ => None,
    };
    (2..=last).map(number).collect()
}

fn setup(e: &EditSession, sheet: usize) -> PivotSetup {
    let cells = &e.workbook().sheets[sheet].cells;
    let at = cells.keys().find_map(|at| e.pivot_setup(sheet, at.0, at.1));
    at.expect("a pivot table that can be changed")
}

fn apply(e: &mut EditSession, sheet: usize, new: &PivotSetup) -> Result<usize, String> {
    let done = e.set_pivot_setup(sheet, (2, 0), new, false);
    done.map_err(|error| error.to_string())
}

fn sum(field: usize) -> PivotMeasureSetup {
    PivotMeasureSetup {
        field,
        function: "sum".into(),
        show_as: "normal".into(),
        base_field: None,
        base_item: None,
        name: String::new(),
    }
}

fn item(name: &str, kind: PivotItemKind) -> PivotItem {
    PivotItem {
        name: name.into(),
        kind: Some(kind),
    }
}

fn text_item(name: &str) -> PivotBase {
    PivotBase::Item(item(name, PivotItemKind::Text))
}

fn margin() -> CalculatedField {
    CalculatedField {
        name: "Margin".into(),
        formula: "Sales-'Unit Cost'".into(),
    }
}

/// With the margin as a second value.
fn with_margin() -> EditSession {
    let mut e = report("rows=2 values=3:sum");
    let mut new = setup(&e, 1);
    new.calculated.push(margin());
    new.measures.push(sum(4));
    apply(&mut e, 1, &new).unwrap();
    e
}

#[test]
fn every_summary_and_every_way_can_be_chosen_and_read_again() {
    let mut e = report("rows=1 columns=2 values=3:sum");
    for (at, function) in pivot_functions().into_iter().enumerate() {
        assert!(!function.english.is_empty() && !function.arabic.is_empty());
        let mut new = setup(&e, 1);
        assert_eq!(new.fields, ["Date", "Region", "Sales", "Unit Cost"]);
        assert_eq!((&new.rows[..], &new.columns[..]), (&[0][..], &[1][..]));
        new.measures[0].function = function.name.into();
        apply(&mut e, 1, &new).unwrap_or_else(|error| panic!("{}: {error}", function.name));
        assert_eq!(setup(&e, 1).measures[0].function, function.name, "{at}");
    }
    for way in pivot_show_ways() {
        assert!(!way.english.is_empty() && !way.arabic.is_empty());
        let mut new = setup(&e, 1);
        new.measures = vec![sum(2)];
        new.measures[0].show_as = way.name.into();
        new.measures[0].base_field = way.needs_field.then_some(1);
        new.measures[0].base_item = way.needs_item.then(|| text_item("West"));
        apply(&mut e, 1, &new).unwrap_or_else(|error| panic!("{}: {error}", way.name));
        let again = reopened(&e);
        for e in [&again, &e] {
            let own = &setup(e, 1).measures[0];
            assert_eq!(own.show_as, way.name);
            assert_eq!(own.base_field, new.measures[0].base_field, "{}", way.name);
            assert_eq!(own.base_item, new.measures[0].base_item, "{}", way.name);
        }
    }
}

#[test]
fn a_neighbour_or_an_item_is_what_values_are_compared_with() {
    let mut e = report("rows=2 values=3:sum");
    let mut new = setup(&e, 1);
    let both = ["East", "West"].map(|name| item(name, PivotItemKind::Text));
    assert_eq!(e.pivot_field_items(&new, 1), both);
    let ways = pivot_show_ways();
    let way = ways.iter().find(|way| way.english == "Difference From");
    new.measures[0].show_as = way.unwrap().name.into();
    new.measures[0].base_field = Some(1);
    for (item, expected) in [
        (PivotBase::Previous, [None, Some(-80.), None]),
        (PivotBase::Next, [Some(80.), None, None]),
        (text_item("West"), [Some(80.), None, None]),
    ] {
        new.measures[0].base_item = Some(item.clone());
        apply(&mut e, 1, &new).unwrap();
        let found = numbers(&e, 1, 1);
        // Excel leaves the item itself blank, or says that it differs by nothing.
        assert_eq!(found[0], expected[0], "{item:?}");
        assert!(found[1] == expected[1] || found[1] == Some(0.), "{item:?}");
        assert_eq!(setup(&e, 1).measures[0].base_item, Some(item));
    }
}

/// The text 45300 and the number 45300 are two items with one name. A change of something else
/// does not make one the other.
#[test]
fn an_edit_of_the_layout_keeps_the_item_of_the_file() {
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "'45300").unwrap();
    e.set_cell_input(0, 3, 1, "45300").unwrap();
    let command = "rows=2 values=3:sum:difference:2:45300";
    e.create_pivot(0, RANGE, command, false).unwrap();
    let file = file_of(&e).replace(TABLE, r#"baseItem="0""#, r#"baseItem="1""#);
    let mut e = open(&file.bytes());
    let mut new = setup(&e, 1);
    let named = new.measures[0].base_item.clone();
    let Some(PivotBase::Item(own)) = &named else {
        panic!("{named:?}");
    };
    assert_eq!(own.name, "45300");
    new.measures.push(sum(3));
    for rtl in [false, true] {
        e.set_pivot_setup(1, (2, 0), &new, rtl).unwrap();
        let again = reopened(&e);
        for e in [&again, &e] {
            let file = file_of(e);
            let table = file.text(TABLE);
            assert_eq!(table.matches(r#"baseItem="1""#).count(), 1, "{table}");
            assert_eq!(setup(e, 1).measures[0].base_item, named);
            assert_eq!(setup(e, 1).measures.len(), 2);
        }
    }
}

#[test]
fn a_calculated_field_works_with_the_sums_of_each_group() {
    let mut e = with_margin();
    let all = [Some(60.), Some(8.), Some(68.)];
    assert_eq!(numbers(&e, 1, 1), [Some(90.), Some(10.), Some(100.)]);
    assert_eq!(numbers(&e, 1, 2), all);
    // The share of the total is the total of one divided by that of the other.
    let mut new = setup(&e, 1);
    new.calculated.push(CalculatedField {
        name: "هامش".into(),
        formula: "ROUND(Margin/Sales, 4)".into(),
    });
    new.measures.push(sum(5));
    apply(&mut e, 1, &new).unwrap();
    assert_eq!(numbers(&e, 1, 3), [Some(0.6667), Some(0.8), Some(0.68)]);
    assert!(e.undo());
    assert_eq!(numbers(&e, 1, 2), all);
    assert_eq!(setup(&e, 1).calculated, [margin()]);
    assert!(e.undo());
    assert!(setup(&e, 1).calculated.is_empty());
    assert!(e.redo() && e.redo());
    assert_eq!(setup(&e, 1).calculated.len(), 2);
    // It follows the data.
    e.set_cell_input(0, 2, 3, "4").unwrap();
    e.create_pivot(1, MergedRange::clamped(2, 0, 2, 0), "refresh", false)
        .unwrap();
    assert_eq!(numbers(&e, 1, 2), [Some(60.), Some(6.), Some(66.)]);
}

#[test]
fn calculated_fields_are_saved_edited_and_removed_in_a_file() {
    let e = with_margin();
    assert!(losses_on_save(e.workbook()).is_empty());
    let mut e = open(&file_of(&e).bytes());
    for (formula, east) in [("Sales-'Unit Cost'", 60.), ("Sales*2", 180.)] {
        let mut new = setup(&e, 1);
        assert_eq!(new.calculated[0].name, "Margin");
        new.calculated[0].formula = formula.into();
        apply(&mut e, 1, &new).unwrap();
        let file = file_of(&e);
        let cache = file.text(CACHE);
        let doc = roxmltree::Document::parse(cache).unwrap();
        let field = doc
            .descendants()
            .find(|n| n.attribute("name") == Some("Margin"))
            .unwrap_or_else(|| panic!("{cache}"));
        assert!(field.has_attribute("formula"), "{cache}");
        assert_eq!(field.attribute("databaseField"), Some("0"));
        let table = file.text(TABLE);
        let doc = roxmltree::Document::parse(table).unwrap();
        let fields = doc.descendants().filter(|n| {
            n.has_tag_name((
                "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
                "pivotField",
            ))
        });
        assert_eq!(fields.count(), 5, "{table}");
        assert!(table.contains(r#"fld="4""#), "{table}");
        e = open(&file.bytes());
        assert_eq!(numbers(&e, 1, 2)[0], Some(east));
        e.create_pivot(1, MergedRange::clamped(2, 0, 2, 0), "refresh", false)
            .unwrap();
        assert_eq!(numbers(&e, 1, 2)[0], Some(east));
    }
    let mut new = setup(&e, 1);
    new.calculated.clear();
    new.measures.truncate(1);
    apply(&mut e, 1, &new).unwrap();
    let file = file_of(&e);
    assert!(!file.text(CACHE).contains("Margin"));
    assert!(!file.text(TABLE).contains(r#"fld="4""#));
    assert_eq!(numbers(&open(&file.bytes()), 1, 1)[0], Some(90.));
}

#[test]
fn a_calculated_field_that_cannot_be_leaves_the_report() {
    let mut e = with_margin();
    let revision = e.revision();
    for (name, formula, message) in [
        ("Sales", "'Unit Cost'", CALCULATED_NAME_MESSAGE),
        ("margin", "Sales", CALCULATED_NAME_MESSAGE),
        ("Other", "Profit*2", CALCULATED_FORMULA_MESSAGE),
        ("Other", "WEBSERVICE(Sales)", CALCULATED_FORMULA_MESSAGE),
        ("Other", "Sales+", CALCULATED_FORMULA_MESSAGE),
        // Not from itself.
        ("Other", "Other+1", CALCULATED_FORMULA_MESSAGE),
    ] {
        let mut new = setup(&e, 1);
        new.calculated.push(CalculatedField {
            name: name.into(),
            formula: formula.into(),
        });
        let error = apply(&mut e, 1, &new).unwrap_err();
        assert!(error.contains(message), "{name}={formula}: {error}");
    }
    assert_eq!(e.revision(), revision);
}

/// Two reports of the same cells: one by region, and one by date.
fn two_reports() -> EditSession {
    let mut e = report("rows=2 values=3:sum");
    e.create_pivot(0, RANGE, "rows=1 values=4:sum", false)
        .unwrap();
    e
}

fn total(e: &EditSession, sheet: usize) -> f64 {
    let all = numbers(e, sheet, 1);
    all.into_iter().flatten().next_back().unwrap()
}

/// A slicer for the region that filters both.
fn sliced() -> (EditSession, u32) {
    let mut e = two_reports();
    let id = e.add_slicer(1, 2, 0, 1).unwrap();
    let targets = e.slicer_targets(id);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets.iter().filter(|one| one.connected).count(), 1);
    let both: Vec<_> = targets.iter().map(|one| (one.sheet, one.cell)).collect();
    e.connect_slicer(id, &both).unwrap();
    (e, id)
}

#[test]
fn a_slicer_filters_every_connected_report_in_one_step() {
    let (mut e, id) = sliced();
    let cards = e.workbook().slicer_cards();
    let [card] = &cards[..] else {
        panic!("{cards:?}");
    };
    assert_eq!((card.caption.as_str(), card.targets), ("Region", 2));
    assert!(!card.is_filtered && card.items.iter().all(|item| item.selected));
    assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
    e.toggle_slicer_item(id, "East", false).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (90., 30.));
    let card = &e.workbook().slicer_cards()[0];
    let chosen = card.items.iter().filter(|item| item.selected);
    assert_eq!(chosen.map(|item| &*item.name).collect::<Vec<_>>(), ["East"]);
    // One step for both.
    assert!(e.undo());
    assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
    assert!(e.redo());
    assert_eq!((total(&e, 1), total(&e, 2)), (90., 30.));
    e.toggle_slicer_item(id, "West", true).unwrap();
    assert!(!e.workbook().slicer_cards()[0].is_filtered);
    e.toggle_slicer_item(id, "West", false).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (10., 2.));
    e.clear_slicer(id).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
}

#[test]
fn slicers_are_kept_in_a_file_and_can_be_used_again() {
    let (mut e, id) = sliced();
    e.toggle_slicer_item(id, "East", false).unwrap();
    assert!(losses_on_save(e.workbook()).is_empty());
    let mut file = file_of(&e);
    for region in ["East", "West"] {
        let caches = file.parts.keys();
        let caches: Vec<_> = caches
            .filter(|path| path.starts_with("xl/slicerCaches/slicerCache"))
            .cloned()
            .collect();
        assert_eq!(caches.len(), 1, "{:?}", file.parts.keys());
        let cache = file.text(&caches[0]);
        assert_eq!(cache.matches("<pivotTable ").count(), 2, "{cache}");
        let cards = file.parts.keys();
        let cards = cards.filter(|path| path.starts_with("xl/slicers/slicer"));
        assert_eq!(cards.count(), 1);
        for (path, text) in &file.parts {
            if path.ends_with(".xml") || path.ends_with(".rels") {
                let text = std::str::from_utf8(text).unwrap();
                roxmltree::Document::parse(text).unwrap_or_else(|why| panic!("{path}: {why}"));
            }
        }
        e = open(&file.bytes());
        let cards = e.workbook().slicer_cards();
        assert_eq!((cards.len(), cards[0].targets), (1, 2));
        let chosen = cards[0].items.iter().filter(|item| item.selected);
        assert_eq!(chosen.map(|item| &*item.name).collect::<Vec<_>>(), [region]);
        let id = cards[0].id;
        e.toggle_slicer_item(id, "West", false).unwrap();
        if region == "East" {
            assert_eq!((total(&e, 1), total(&e, 2)), (10., 2.));
            file = file_of(&e);
        } else {
            // The only one again is all of them.
            assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
            e.delete_slicer(id).unwrap();
            let file = file_of(&e);
            let is_slicer = |path: &&String| path.to_lowercase().contains("slicer");
            assert_eq!(file.parts.keys().find(is_slicer), None);
            assert!(open(&file.bytes()).workbook().slicer_cards().is_empty());
        }
    }
}

#[test]
fn an_open_document_says_that_it_loses_slicers() {
    let (e, _) = sliced();
    let lost = ods_omissions(e.workbook());
    assert!(lost.contains(&LossKind::Slicers) && lost.contains(&LossKind::PivotTables));
    let ods = write_ods(e.workbook()).unwrap();
    let ods = EditSession::open(&ods, Some("a.ods"), &SecurityLimits::default()).unwrap();
    assert!(ods.workbook().slicer_cards().is_empty());
    assert!(!ods_omissions(ods.workbook()).contains(&LossKind::Slicers));
}

#[test]
fn slicers_only_connect_reports_of_the_same_cells() {
    let mut e = two_reports();
    let other = MergedRange::clamped(0, 1, 3, 3);
    e.create_pivot(0, other, "rows=1 values=2:sum", false)
        .unwrap();
    let id = e.add_slicer(1, 2, 0, 1).unwrap();
    assert!(e.slicer_targets(id).iter().all(|target| target.sheet != 3));
    let revision = e.revision();
    let error = e.connect_slicer(id, &[(1, (2, 0)), (3, (2, 0))]);
    assert!(error.unwrap_err().to_string().contains(SLICER_MESSAGE));
    assert!(e.add_slicer(0, 1, 1, 1).is_err());
    assert!(e.add_slicer(1, 2, 0, 9).is_err());
    assert!(e.toggle_slicer_item(id, "North", false).is_err());
    assert_eq!(e.revision(), revision);
}

/// Reports with a common slicer have the same fields in the file.
#[test]
fn connected_reports_share_their_calculated_fields() {
    let (mut e, _) = sliced();
    let mut new = setup(&e, 1);
    new.calculated.push(margin());
    new.measures.push(sum(4));
    apply(&mut e, 1, &new).unwrap();
    assert_eq!(setup(&e, 2).calculated, [margin()]);
    let mut other = setup(&e, 2);
    other.measures.push(sum(4));
    apply(&mut e, 2, &other).unwrap();
    // The other one shows it, so that it cannot go here.
    new.calculated.clear();
    new.measures.truncate(1);
    let error = apply(&mut e, 1, &new).unwrap_err();
    assert!(error.contains(CALCULATED_USED_MESSAGE), "{error}");
    let again = reopened(&e);
    assert_eq!(setup(&again, 1).calculated, [margin()]);
    assert_eq!(setup(&again, 2).calculated, [margin()]);
    assert_eq!(numbers(&again, 2, 2).last(), Some(&Some(68.)));
}

/// All cells of the other sheet can be changed, but not its pivot table.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_protected_sheet_keeps_the_calculated_fields_of_its_report() {
    // Connected by the slicer, and by the numbers that they share in a file.
    for is_file in [false, true] {
        let (mut e, _) = sliced();
        let unlocked = StylePatch {
            unlocked: Some(true),
            ..Default::default()
        };
        e.set_range_style(2, 0, 0, 30, 10, &unlocked).unwrap();
        if is_file {
            e = reopened(&e);
        }
        e.protect_sheet(2, &[], "").unwrap();
        let state = |e: &EditSession| (e.revision(), numbers(e, 1, 1), numbers(e, 2, 1));
        let before = state(&e);
        let mut new = setup(&e, 1);
        new.calculated.push(margin());
        new.measures.push(sum(4));
        assert!(apply(&mut e, 1, &new).is_err(), "{is_file}");
        assert_eq!(state(&e), before);
        assert!(setup(&e, 1).calculated.is_empty());
        // The other report has nothing to do with this.
        let mut own = setup(&e, 1);
        own.measures[0].function = "max".into();
        apply(&mut e, 1, &own).unwrap();
        assert_eq!(numbers(&e, 2, 1), before.2);

        e.unprotect_sheet(2, "").unwrap();
        assert!(setup(&e, 2).calculated.is_empty());
        apply(&mut e, 1, &new).unwrap();
        assert_eq!(setup(&e, 2).calculated, [margin()]);
    }
}

/// The regions are the text 45300, West and the number 45300.
fn look_alikes() -> EditSession {
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "'45300").unwrap();
    e.set_cell_input(0, 3, 1, "45300").unwrap();
    e.create_pivot(0, RANGE, "rows=2 values=3:sum", false)
        .unwrap();
    e
}

/// The sum of the sales compared with an item of the regions.
fn compared(with: PivotBase) -> PivotMeasureSetup {
    PivotMeasureSetup {
        show_as: "difference".into(),
        base_field: Some(1),
        base_item: Some(with),
        ..sum(2)
    }
}

#[test]
fn a_number_and_a_text_that_look_the_same_are_two_items() {
    let mut e = look_alikes();
    let (number, text) = (
        item("45300", PivotItemKind::Number),
        item("45300", PivotItemKind::Text),
    );
    let items = e.pivot_field_items(&setup(&e, 1), 1);
    let west = item("West", PivotItemKind::Text);
    assert_eq!(items, [number.clone(), text.clone(), west]);
    assert_eq!(
        numbers(&e, 1, 1),
        [Some(60.), Some(30.), Some(10.), Some(100.)]
    );
    // The number sold 60, and the text 30.
    for (own, at, difference) in [(&text, 0, 30.), (&number, 1, -30.), (&text, 0, 30.)] {
        let mut new = setup(&e, 1);
        new.measures = vec![compared(PivotBase::Item(own.clone()))];
        apply(&mut e, 1, &new).unwrap();
        let again = reopened(&e);
        for e in [&e, &again] {
            assert_eq!(numbers(e, 1, 1)[at], Some(difference), "{own:?}");
            let read = setup(e, 1).measures[0].base_item.clone();
            assert_eq!(read, Some(PivotBase::Item(own.clone())));
        }
        e = again;
    }
}

/// The number is gone from the data. Somebody who edits a formula does not ask to compare with
/// the text instead.
#[test]
fn an_edit_of_a_formula_keeps_an_item_that_is_gone() {
    let mut e = look_alikes();
    let mut new = setup(&e, 1);
    let number = PivotBase::Item(item("45300", PivotItemKind::Number));
    new.measures.push(compared(number.clone()));
    new.calculated.push(margin());
    apply(&mut e, 1, &new).unwrap();
    e.set_cell_input(0, 3, 1, "East").unwrap();
    let mut new = setup(&e, 1);
    // Only its name, as a command has it.
    new.measures[1].base_item = Some(PivotBase::Item("45300".into()));
    new.calculated[0].formula = "Sales*2".into();
    apply(&mut e, 1, &new).unwrap();
    let own = setup(&e, 1);
    assert_eq!(own.calculated[0].formula, "Sales*2");
    assert_eq!(own.measures[1].base_item, Some(number));
}

#[test]
fn fields_move_between_the_sides_and_the_filters_of_a_report() {
    let mut e = with_margin();
    let mut new = setup(&e, 1);
    new.rows = vec![0, 1];
    new.filters = vec![(1, vec!["East".into()])];
    assert!(apply(&mut e, 1, &new).is_ok());
    let own = setup(&e, 1);
    assert_eq!((own.rows, own.filters), (new.rows.clone(), new.filters));
    assert_eq!(own.calculated, [margin()]);
    let mut new = setup(&e, 1);
    new.rows = vec![1, 0];
    new.filters.clear();
    apply(&mut e, 1, &new).unwrap();
    new.rows = vec![1];
    new.columns = vec![0];
    new.measures.truncate(1);
    apply(&mut e, 1, &new).unwrap();
    let again = reopened(&e);
    for e in [&e, &again] {
        let own = setup(e, 1);
        assert_eq!((&own.rows[..], &own.columns[..]), (&[1][..], &[0][..]));
        assert!(own.filters.is_empty());
    }
    for _ in 0..3 {
        assert!(e.undo());
    }
    assert_eq!(setup(&e, 1).rows, [1]);
}

/// Nothing changes when one of the sheets does not let people change its pivot tables.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn every_sheet_with_a_connected_report_has_to_allow_a_change() {
    let (mut e, id) = sliced();
    e.toggle_slicer_item(id, "East", false).unwrap();
    let both: Vec<_> = e
        .slicer_targets(id)
        .iter()
        .map(|target| (target.sheet, target.cell))
        .collect();
    let state = |e: &EditSession| {
        let cards = e.workbook().slicer_cards();
        (e.revision(), cards, total(e, 1), total(e, 2))
    };
    // The second report would leave the slicer.
    e.protect_sheet(2, &[], "").unwrap();
    let before = state(&e);
    assert_eq!((before.2, before.3), (90., 30.));
    assert!(e.connect_slicer(id, &both[..1]).is_err());
    assert!(e.delete_slicer(id).is_err());
    assert!(e.clear_slicer(id).is_err());
    assert_eq!(state(&e), before);
    e.unprotect_sheet(2, "").unwrap();
    e.connect_slicer(id, &both[..1]).unwrap();
    // It would come back.
    e.protect_sheet(2, &[], "").unwrap();
    let before = state(&e);
    assert!(e.connect_slicer(id, &both).is_err());
    assert_eq!(state(&e), before);
    e.unprotect_sheet(2, "").unwrap();
    // The card is on the first sheet, also if it only filters the other one.
    e.connect_slicer(id, &both[1..]).unwrap();
    e.protect_sheet(1, &[], "").unwrap();
    let before = state(&e);
    assert!(e.connect_slicer(id, &both[1..]).is_err());
    assert!(e.delete_slicer(id).is_err());
    assert_eq!(state(&e), before);
    e.unprotect_sheet(1, "").unwrap();
    e.delete_slicer(id).unwrap();
    assert!(e.workbook().slicer_cards().is_empty());
}

fn part_of(file: &Package, start: &str) -> String {
    let mut all = file.parts.keys().filter(|path| path.starts_with(start));
    let found = all.next().unwrap_or_else(|| panic!("no {start}"));
    assert_eq!(all.next(), None);
    found.clone()
}

/// Another program can choose items in the slicer that the filter of the first report does not
/// say, and mark those without records.
#[test]
fn a_new_title_keeps_the_marks_of_the_items_in_the_file() {
    let (mut e, id) = sliced();
    e.toggle_slicer_item(id, "East", false).unwrap();
    let file = file_of(&e);
    let path = part_of(&file, "xl/slicerCaches/");
    let file = file
        .replace(
            &path,
            "tabular pivotCacheId=",
            r#"tabular sortOrder="descending" showMissing="0" pivotCacheId="#,
        )
        .replace(&path, r#"i x="1"/>"#, r#"i x="1" s="1" nd="1"/>"#);
    let mut e = open(&file.bytes());
    let id = e.workbook().slicer_cards()[0].id;
    e.set_slicer_caption(id, "المنطقة").unwrap();
    let saved = file_of(&e);
    let cache = saved.text(&path);
    for kept in [r#"sortOrder="descending""#, r#"showMissing="0""#] {
        assert!(cache.contains(kept), "{kept}: {cache}");
    }
    assert_eq!(cache.matches(r#" s="1""#).count(), 2, "{cache}");
    assert_eq!(cache.matches(r#" nd="1""#).count(), 1, "{cache}");
    let cards = part_of(&saved, "xl/slicers/");
    assert!(saved.text(&cards).contains("المنطقة"));
    // Somebody who chooses decides.
    let mut e = open(&saved.bytes());
    let id = e.workbook().slicer_cards()[0].id;
    e.toggle_slicer_item(id, "West", false).unwrap();
    let saved = file_of(&e);
    let cache = saved.text(&path);
    assert_eq!(cache.matches(r#" s="1""#).count(), 1, "{cache}");
    assert!(cache.contains(r#"sortOrder="descending""#), "{cache}");
}

/// The drawing is only read for the places of the cards. One that is too deep to be read does
/// not harm anything else.
#[test]
fn a_drawing_beyond_the_limits_does_not_take_the_slicers_along() {
    let (e, _) = sliced();
    let file = file_of(&e);
    let path = part_of(&file, "xl/drawings/drawing");
    let deep = SecurityLimits::default().max_xml_depth + 10;
    let deep = format!("{}{}", "<a>".repeat(deep), "</a>".repeat(deep));
    for text in [
        format!("<x>{deep}</x>"),
        r#"<!DOCTYPE x [<!ENTITY a "aaaa">]><x>&a;&a;</x>"#.to_owned(),
    ] {
        let mut file = file.clone();
        file.parts.insert(path.clone(), text.into_bytes());
        let mut e = open(&file.bytes());
        let cards = e.workbook().slicer_cards();
        assert_eq!((cards.len(), cards[0].targets), (1, 2));
        e.toggle_slicer_item(cards[0].id, "West", false).unwrap();
        assert_eq!((total(&e, 1), total(&e, 2)), (10., 2.));
    }
}

/// Both reports with a timeline: 1 and 2 January, and 1 February 2024.
fn timed() -> (EditSession, u32) {
    let mut e = sales();
    let dates = StylePatch {
        num_fmt_code: Some(Some("yyyy-mm-dd".into())),
        ..Default::default()
    };
    e.set_range_style(0, 1, 0, 3, 0, &dates).unwrap();
    e.create_pivot(0, RANGE, "rows=2 values=3:sum", false)
        .unwrap();
    e.create_pivot(0, RANGE, "rows=1 values=4:sum", false)
        .unwrap();
    let id = e.add_timeline(1, 2, 0, 0).unwrap();
    let targets = e.slicer_targets(id);
    let both: Vec<_> = targets.iter().map(|one| (one.sheet, one.cell)).collect();
    assert_eq!(both.len(), 2);
    e.connect_slicer(id, &both).unwrap();
    (e, id)
}

fn card(e: &EditSession) -> SlicerCard {
    let mut cards = e.workbook().slicer_cards();
    assert_eq!(cards.len(), 1);
    cards.remove(0)
}

fn periods(e: &EditSession) -> Vec<(String, bool)> {
    let items = card(e).items.into_iter();
    items.map(|item| (item.name, item.selected)).collect()
}

fn all_of(names: &[&str], chosen: &[bool]) -> Vec<(String, bool)> {
    let names = names.iter().map(|name| name.to_string());
    names.zip(chosen.iter().copied()).collect()
}

#[test]
fn a_timeline_filters_every_connected_report_by_its_days() {
    let (mut e, id) = timed();
    let own = card(&e);
    assert_eq!((own.level, own.targets), (Some(TimelineLevel::Months), 2));
    assert!(!own.is_filtered);
    let months = ["2024-01", "2024-02"];
    assert_eq!(periods(&e), all_of(&months, &[true, true]));
    e.choose_timeline(id, 1, 1).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (60., 20.));
    assert_eq!(periods(&e), all_of(&months, &[false, true]));
    // One step for both.
    assert!(e.undo());
    assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
    assert!(!card(&e).is_filtered);
    assert!(e.redo());
    assert_eq!((total(&e, 1), total(&e, 2)), (60., 20.));

    // Another length of the periods shows the same days.
    let days = ["2024-01-01", "2024-01-02", "2024-02-01"];
    for (level, names, chosen) in [
        (TimelineLevel::Years, &["2024"][..], &[true][..]),
        (TimelineLevel::Quarters, &["2024-Q1"], &[true]),
        (TimelineLevel::Days, &days, &[false, false, true]),
    ] {
        e.set_timeline_level(id, level).unwrap();
        assert_eq!(card(&e).level, Some(level));
        assert_eq!(periods(&e), all_of(names, chosen), "{level:?}");
        assert_eq!(total(&e, 1), 60.);
    }
    // From either end.
    e.choose_timeline(id, 1, 0).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (40., 12.));
    assert_eq!(periods(&e), all_of(&days, &[true, true, false]));
    e.clear_slicer(id).unwrap();
    assert_eq!((total(&e, 1), total(&e, 2)), (100., 32.));
    assert!(!card(&e).is_filtered);
}

#[test]
fn a_timeline_finds_new_dates_of_its_days() {
    let (mut e, id) = timed();
    e.choose_timeline(id, 0, 0).unwrap();
    assert_eq!(total(&e, 1), 40.);
    // From February to the end of January.
    e.set_cell_input(0, 3, 0, "45322").unwrap();
    e.create_pivot(1, MergedRange::clamped(2, 0, 2, 0), "refresh", false)
        .unwrap();
    assert_eq!(total(&e, 1), 100.);
}

#[test]
fn timelines_are_kept_in_a_file_and_can_be_used_again() {
    let (mut e, id) = timed();
    e.choose_timeline(id, 1, 1).unwrap();
    assert!(losses_on_save(e.workbook()).is_empty());
    let mut file = file_of(&e);
    for (at, sales, days) in [
        (0, 60., ("2024-02-01", "2024-02-29")),
        (1, 40., ("2024-01-01", "2024-01-31")),
    ] {
        for (path, text) in &file.parts {
            if path.ends_with(".xml") || path.ends_with(".rels") {
                let text = std::str::from_utf8(text).unwrap();
                roxmltree::Document::parse(text).unwrap_or_else(|why| panic!("{path}: {why}"));
            }
        }
        part_of(&file, "xl/timelines/timeline");
        let cache = file.text(&part_of(&file, "xl/timelineCaches/timelineCache"));
        let chosen = format!(
            r#"selection startDate="{}T00:00:00" endDate="{}T00:00:00""#,
            days.0, days.1
        );
        assert!(cache.contains(&chosen), "{cache}");
        assert_eq!(cache.matches("<pivotTable ").count(), 2, "{cache}");
        assert!(file.text(TABLE).contains("dateBetween"));
        e = open(&file.bytes());
        let own = card(&e);
        assert_eq!((own.level, own.targets), (Some(TimelineLevel::Months), 2));
        assert!(own.is_filtered && own.items[1 - at].selected && !own.items[at].selected);
        assert_eq!(total(&e, 1), sales);
        e.choose_timeline(own.id, at, at).unwrap();
        file = file_of(&e);
    }
    let mut e = open(&file.bytes());
    let id = card(&e).id;
    e.delete_slicer(id).unwrap();
    let file = file_of(&e);
    let is_timeline = |path: &&String| path.to_lowercase().contains("timeline");
    assert_eq!(file.parts.keys().find(is_timeline), None);
    let e = open(&file.bytes());
    assert!(e.workbook().slicer_cards().is_empty());
    // The report keeps its filter.
    assert_eq!(total(&e, 1), 60.);
}

/// The first and the last date are no days next to each other, so that only the items can say
/// which ones they are.
#[test]
fn single_dates_beside_a_timeline_stay_chosen_in_a_file() {
    let (mut e, id) = timed();
    e.choose_timeline(id, 0, 0).unwrap();
    let chosen = vec!["45292".to_owned(), "45323".to_owned()];
    let mut new = setup(&e, 1);
    new.filters.retain(|(field, _)| *field != 0);
    new.filters.push((0, chosen.clone()));
    apply(&mut e, 1, &new).unwrap();
    let refresh = |e: &mut EditSession| {
        for sheet in [1, 2] {
            let cell = MergedRange::clamped(2, 0, 2, 0);
            e.create_pivot(sheet, cell, "refresh", false).unwrap();
        }
        (total(e, 1), total(e, 2))
    };
    // The second time only the title of the card is new.
    for title in ["Dates", "التواريخ"] {
        assert_eq!(refresh(&mut e), (90., 30.), "{title}");
        let own = card(&e);
        assert!(own.is_filtered, "{title}");
        e.set_timeline_level(own.id, TimelineLevel::Days).unwrap();
        let days = ["2024-01-01", "2024-01-02", "2024-02-01"];
        assert_eq!(periods(&e), all_of(&days, &[true, false, true]));
        let file = file_of(&e);
        for table in [TABLE, "xl/pivotTables/pivotTable2.xml"] {
            let text = file.text(table);
            assert_eq!(text.matches(r#" h="1""#).count(), 1, "{title}: {text}");
            assert!(!text.contains("dateBetween"), "{title}: {text}");
        }
        e = open(&file.bytes());
        for sheet in [1, 2] {
            let own = setup(&e, sheet).filters;
            assert_eq!(own, [(0, chosen.clone())], "{title}");
        }
        let id = card(&e).id;
        e.set_slicer_caption(id, title).unwrap();
        e = reopened(&e);
        assert_eq!(card(&e).caption, title);
    }
    assert_eq!(refresh(&mut e), (90., 30.));
    let id = card(&e).id;
    e.clear_slicer(id).unwrap();
    assert!(!file_of(&e).text(TABLE).contains(r#" h="1""#));
    let mut e = reopened(&e);
    assert!(!card(&e).is_filtered);
    assert_eq!(refresh(&mut e), (100., 32.));
}

/// Files have the names of these relationships with and without capitals, and in the plural.
#[test]
fn timelines_are_found_by_every_name_of_their_links() {
    let (mut e, id) = timed();
    e.choose_timeline(id, 1, 1).unwrap();
    let written = file_of(&e);
    let link = |year: u32, name: &str| {
        format!(r#""http://schemas.microsoft.com/office/{year}/relationships/{name}""#)
    };
    let links = |file: &Package, name: &str| {
        let all = file.parts.keys().filter(|path| path.ends_with(".rels"));
        all.map(|path| file.text(path).matches(name).count())
            .sum::<usize>()
    };
    for (year, cards, choice) in [
        (2011, "timeline", "timelineCache"),
        (2010, "Timeline", "TimelineCache"),
        (2011, "timelines", "timelineCaches"),
    ] {
        let mut file = written.clone();
        let (cards, choice) = (link(year, cards), link(year, choice));
        for (path, data) in &mut file.parts {
            if path.ends_with(".rels") {
                let text = std::str::from_utf8(data).unwrap();
                let text = text.replace(&link(2011, "timeline"), &cards);
                *data = text
                    .replace(&link(2011, "timelineCache"), &choice)
                    .into_bytes();
            }
        }
        assert_eq!((links(&file, &cards), links(&file, &choice)), (1, 1));
        let mut e = open(&file.bytes());
        let own = card(&e);
        assert!(own.is_filtered && own.targets == 2, "{cards}");
        e.choose_timeline(own.id, 0, 0).unwrap();
        assert!(losses_on_save(e.workbook()).is_empty(), "{cards}");
        // The parts that were there have the new days. There are no second ones.
        let file = file_of(&e);
        part_of(&file, "xl/timelines/timeline");
        let days = file.text(&part_of(&file, "xl/timelineCaches/timelineCache"));
        assert!(
            days.contains(r#"startDate="2024-01-01T00:00:00""#),
            "{days}"
        );
        assert_eq!((links(&file, &cards), links(&file, &choice)), (1, 1));
        let e = open(&file.bytes());
        assert_eq!((total(&e, 1), card(&e).targets), (40., 2));
    }
}

#[test]
fn an_open_document_says_that_it_loses_timelines() {
    let (mut e, id) = timed();
    e.choose_timeline(id, 0, 0).unwrap();
    assert!(ods_omissions(e.workbook()).contains(&LossKind::Slicers));
    let ods = write_ods(e.workbook()).unwrap();
    let ods = EditSession::open(&ods, Some("a.ods"), &SecurityLimits::default()).unwrap();
    assert!(ods.workbook().slicer_cards().is_empty());
    assert_eq!(total(&ods, 1), 40.);
}

#[test]
fn a_timeline_needs_dates_and_periods_that_are_there() {
    let (mut e, id) = timed();
    let revision = e.revision();
    // Names, and numbers that are no dates.
    for field in [1, 2] {
        let error = e.add_timeline(1, 2, 0, field).unwrap_err();
        assert!(error.to_string().contains(TIMELINE_MESSAGE), "{error}");
    }
    // A field has one card that says what its filter is.
    assert!(e.add_slicer(1, 2, 0, 0).is_err());
    assert!(e.choose_timeline(id, 0, 2).is_err());
    assert!(e.choose_slicer_items(id, &["45292".into()]).is_err());
    assert_eq!(e.revision(), revision);
    let other = e.add_slicer(1, 2, 0, 1).unwrap();
    assert!(e.choose_timeline(other, 0, 0).is_err());
    assert!(e.set_timeline_level(other, TimelineLevel::Days).is_err());
    #[cfg(not(target_arch = "wasm32"))]
    {
        e.protect_sheet(2, &[], "").unwrap();
        assert!(e.choose_timeline(id, 0, 0).is_err());
    }
    assert_eq!(total(&e, 1), 100.);
}
