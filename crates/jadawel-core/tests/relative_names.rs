// SPDX-License-Identifier: MPL-2.0
//! Relative defined names as saved by Excel, including its cached values.
use jadawel_core::{
    formula::{
        audit::{self, Target},
        parse_formula, DependencyGraph,
    },
    model::{MAX_EXCEL_COLS, MAX_EXCEL_ROWS},
    Cell, CellValue, EditSession, Workbook,
};
mod cells;
use cells::*;

fn excel() -> EditSession {
    EditSession::open(
        include_bytes!("fixtures/relative-names.xlsx"),
        Some("relative-names.xlsx"),
        &Default::default(),
    )
    .unwrap()
}

fn numbers(s: &EditSession) -> [String; 8] {
    ["D5", "E5", "F5", "G5", "H5", "J5", "L5", "D6"].map(|cell| shown(s, cell))
}

#[test]
fn transpose_resolves_relative_names_at_the_pasted_formula() {
    let mut s = excel();
    // NextValue points one row down and one column right on Data.
    s.set_cell_input(1, 2, 2, "37").unwrap();
    let clip = copy(&s, "D5");
    s.paste_special(
        0,
        at("B2"),
        &clip,
        jadawel_core::PasteOptions {
            transpose: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(formula(&s, "B2"), "NextValue");
    assert_eq!(shown(&s, "B2"), "37");
    assert!(s.undo());
    assert!(s.redo());
    assert_eq!(shown(&s, "B2"), "37");
}

#[test]
fn excel_names_survive_recalculation_edits_and_save() {
    // Excel saved this with D5 selected. Its definitions still count from A1.
    let mut s = excel();
    let expected = ["11", "13", "24", "39", "23", "29", "31", "41"];
    assert_eq!(numbers(&s), expected);
    s.recalculate_with_date(None).unwrap();
    assert_eq!(numbers(&s), expected);
    for (row, col, input) in [
        (5, 4, "=A1*2"),
        (5, 5, "12"),
        (5, 6, "16"),
        (5, 7, "30"),
        (5, 1, "25"),
        (1, 10, "28"),
        (3, 10, "32"),
        (6, 4, "36"),
    ] {
        s.set_cell_input(1, row, col, input).unwrap();
    }
    s.set_cell_input(1, 0, 0, "10").unwrap();
    s.set_cell_input(2, 5, 7, "21").unwrap();
    let changed = ["20", "12", "26", "51", "25", "28", "32", "40"];
    assert_eq!(numbers(&s), changed);
    assert!(s.recalc_report().old_results.is_empty());
    let wb = reopened(s.workbook());
    assert_eq!(wb.defined_names["NextValue"], "Data!B2");
    assert_eq!(wb.defined_names["AboveLeft"], "Data!XFD1048576");
    assert_eq!(wb.sheets[0].local_names()["OwnValue"], "Data!B$2");
    let mut s = EditSession::from_workbook(wb);
    assert_eq!(numbers(&s), changed);
    s.set_cell_input(1, 0, 0, "11").unwrap();
    assert_eq!(shown(&s, "D5"), "22");
    assert_eq!(shown(&s, "F5"), "27");
    assert_eq!(formula(&s, "D5"), "NextValue");
}

#[test]
fn aliases_nested_expressions_and_sheet_scope_keep_the_callers_coordinates() {
    let mut wb = excel().workbook().clone();
    for (name, text) in [
        ("Alias", "Pages"),
        ("Pair", "TwoValues"),
        ("Fixed", "Data!$A$1"),
        ("Combined", "SUM(Alias)+Fixed+Data!B2"),
        ("OwnValue", "100"),
    ] {
        wb.defined_names.insert(name.into(), text.into());
    }
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "G5", "=Combined");
    assert_eq!(shown(&s, "G5"), "65");
    put(&mut s, "D5", "=SUM(Pair)");
    assert_eq!(shown(&s, "D5"), "48");
    put(&mut s, "J5", "=OwnValue+1");
    assert_eq!(shown(&s, "J5"), "30");
    s.set_cell_input(2, 4, 9, "=Report!OwnValue+OwnValue")
        .unwrap();
    assert_eq!(
        s.workbook().sheets[2].get_cell(4, 9).unwrap().value,
        CellValue::Number(129.)
    );
    s.set_cell_input(2, 5, 7, "1").unwrap();
    assert_eq!(shown(&s, "G5"), "46");
}

#[test]
fn managed_aliases_keep_the_callers_position_across_scopes() {
    let mut s = EditSession::new_blank(false);
    let other = s.add_sheet("Other Sheet", false).unwrap();
    s.set_name(Some(other), None, "NextRow", "A2", "").unwrap();
    s.set_name(None, None, r"\A1", "'Other Sheet'!nextrow", "")
        .unwrap();
    s.set_name(None, None, "Below", r"\A1", "").unwrap();
    s.set_cell_input(other, 5, 3, "42").unwrap();
    put(&mut s, "D5", "=below");
    assert_eq!(shown(&s, "D5"), "42");
    let places = jadawel_core::find_places_at(s.workbook(), 0, (4, 3), "Below").unwrap();
    assert_eq!(
        places,
        [jadawel_core::Place {
            sheet: other,
            cells: Some(at("D6"))
        }]
    );
}

#[test]
fn graph_and_audit_follow_each_shifted_target_and_detect_a_cycle() {
    let mut wb = session(&[("A1", "3"), ("B4", "=A1"), ("C4", "=B4")])
        .workbook()
        .clone();
    wb.defined_names.insert("Previous".into(), "XFD1".into());
    wb.defined_names.insert("Twice".into(), "2*Previous".into());
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "C4", "=Twice");
    put(&mut s, "D4", "=Twice");
    put(&mut s, "A1", "5");
    assert_eq!(shown(&s, "D4"), "20");
    let parsed = [(0, 3, 2), (0, 3, 3)]
        .map(|cell| (cell, parse_formula("Twice", 64).unwrap()))
        .into();
    let graph = DependencyGraph::try_build(s.workbook(), &parsed).unwrap();
    assert_eq!(graph.deps[&(0, 3, 2)], [(0, 3, 1)]);
    assert_eq!(graph.deps[&(0, 3, 3)], [(0, 3, 2)]);
    assert_eq!(
        audit::precedents(s.workbook(), (0, 3, 3)),
        [Target::cell((0, 3, 2))]
    );
    assert_eq!(
        audit::dependents(s.workbook(), (0, 3, 1)),
        [Target::cell((0, 3, 2))]
    );
    put(&mut s, "B4", "=D4");
    assert_eq!(shown(&s, "D4"), "#CIRC!");
    put(&mut s, "B4", "4");
    assert_eq!(shown(&s, "D4"), "16");
}

#[test]
fn coordinates_wrap_at_the_bottom_right_corner() {
    let mut s = excel();
    let last = (MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
    s.set_cell_input(0, last.0, last.1, "=NextValue").unwrap();
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(last.0, last.1)
            .unwrap()
            .value,
        CellValue::Number(7.)
    );
    s.set_cell_input(1, 0, 0, "33").unwrap();
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(last.0, last.1)
            .unwrap()
            .value,
        CellValue::Number(33.)
    );
}

fn arrays() -> Workbook {
    let mut wb = session(&[("E6", "4"), ("E7", "6"), ("G6", "7"), ("G7", "9")])
        .workbook()
        .clone();
    wb.defined_names.insert("Pair".into(), "B2:B3".into());
    wb.defined_names.insert("SingleValue".into(), "B2".into());
    wb
}

#[test]
fn subtotal_and_aggregate_scan_the_range_relative_to_each_caller() {
    let mut s = EditSession::from_workbook(arrays());
    put(&mut s, "D5", "=SUBTOTAL(9,Pair)");
    put(&mut s, "F5", "=AGGREGATE(9,0,Pair)");
    assert_eq!(shown(&s, "D5"), "10");
    assert_eq!(shown(&s, "F5"), "16");
    put(&mut s, "E7", "11");
    put(&mut s, "G6", "3");
    assert_eq!(shown(&s, "D5"), "15");
    assert_eq!(shown(&s, "F5"), "12");
}

#[test]
fn dynamic_array_reads_a_relative_range_at_the_spill_anchor() {
    let mut s = EditSession::from_workbook(arrays());
    put(&mut s, "D5", "=Pair*2");
    assert_eq!(column(&s, "D", 5..=6), ["8", "12"]);
    put(&mut s, "E7", "11");
    assert_eq!(column(&s, "D", 5..=6), ["8", "22"]);
}

#[test]
fn legacy_array_uses_the_anchor_for_both_a_scalar_and_a_range() {
    let mut wb = arrays();
    for (col, range, text) in [(3, "D5:D6", "Pair*2"), (5, "F5:F6", "SingleValue")] {
        wb.sheets[0].set_cell(
            4,
            col,
            Cell {
                formula: Some(text.into()),
                array_range: Some(at(range)),
                ..Default::default()
            },
        );
    }
    let mut s = EditSession::from_workbook(wb);
    put(&mut s, "E7", "10");
    assert_eq!(column(&s, "D", 5..=6), ["8", "20"]);
    assert_eq!(column(&s, "F", 5..=6), ["7", "7"]);
    put(&mut s, "G6", "3");
    assert_eq!(column(&s, "F", 5..=6), ["3", "3"]);
}

#[test]
fn excel_names_keep_their_sheet_endpoints_when_exported_to_ods() {
    // An outline ending on the last emitted row must close before local names.
    let mut source = excel();
    source
        .outline(
            0,
            false,
            999,
            1000,
            jadawel_core::edit::outline::Outline::Group,
        )
        .unwrap();
    let data = jadawel_core::write_ods(source.workbook()).unwrap();
    let mut s = EditSession::open(&data, Some("copy.ods"), &Default::default()).unwrap();
    assert_eq!(s.workbook().sheets[0].outline_line(false, 1000).0, 1);
    s.set_cell_input(2, 5, 7, "22").unwrap();
    assert_eq!(
        numbers(&s),
        ["11", "13", "24", "41", "23", "29", "31", "41"]
    );
}
