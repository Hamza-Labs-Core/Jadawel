// SPDX-License-Identifier: MPL-2.0
//! The parts of a pivot table one by one: how its values are shown, the fields that a formula
//! makes, and the slicers that filter several of them together.
mod package;

use jadawel_core::edit::{
    pivot_functions, pivot_show_ways, PivotBase, PivotMeasureSetup, PivotSetup,
    CALCULATED_USED_MESSAGE, SLICER_MESSAGE,
};
use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
use jadawel_core::model::MergedRange;
use jadawel_core::{
    write_ods, write_xlsx, CalculatedField, CellValue, EditSession, SecurityLimits,
    CALCULATED_FORMULA_MESSAGE, CALCULATED_NAME_MESSAGE,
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
        new.measures[0].base_item = way.needs_item.then(|| PivotBase::Item("West".into()));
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
    assert_eq!(e.pivot_field_items(&new, 1), ["East", "West"]);
    let ways = pivot_show_ways();
    let way = ways.iter().find(|way| way.english == "Difference From");
    new.measures[0].show_as = way.unwrap().name.into();
    new.measures[0].base_field = Some(1);
    for (item, expected) in [
        (PivotBase::Previous, [None, Some(-80.), None]),
        (PivotBase::Next, [Some(80.), None, None]),
        (PivotBase::Item("West".into()), [Some(80.), None, None]),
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
    let named = Some(PivotBase::Item("45300".into()));
    assert_eq!(new.measures[0].base_item, named);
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
    numbers(e, sheet, 1).into_iter().flatten().last().unwrap()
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
