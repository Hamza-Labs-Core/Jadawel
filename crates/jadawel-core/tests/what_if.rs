// SPDX-License-Identifier: MPL-2.0
mod package;
use jadawel_core::{
    calculation::{Calculation, Mode},
    edit::Forecast,
    model::{parse_cell_ref, parse_range_ref, Cell, CellError, CellValue, ChartKind, MergedRange},
    parse_bytes,
    what_if::Scenario,
    write_ods, write_xlsx, EditSession, EvalLimits, SecurityLimits,
};
use package::{Package, SALES};

fn book(cells: &[(&str, &str)]) -> EditSession {
    let mut e = EditSession::new_blank(false);
    for (at, text) in cells {
        let (r, c) = parse_cell_ref(at).unwrap();
        e.set_cell_input(0, r, c, text).unwrap();
    }
    e
}
fn number(e: &EditSession, s: usize, at: &str) -> f64 {
    e.workbook().sheets[s].cells[&parse_cell_ref(at).unwrap()]
        .value
        .as_f64()
        .unwrap()
}
fn open(bytes: &[u8], name: &str) -> EditSession {
    EditSession::open(bytes, Some(name), &Default::default()).unwrap()
}

#[test]
fn both_one_input_orientations_and_multiple_outputs() {
    let mut e = book(&[
        ("A1", "2"),
        ("C1", "=A1*3"),
        ("D1", "=A1+10"),
        ("B2", "4"),
        ("B3", "5"),
    ]);
    let area = parse_range_ref("B1:D3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    assert_eq!(number(&e, 0, "C2"), 12.);
    assert_eq!(number(&e, 0, "D3"), 15.);
    assert_eq!(number(&e, 0, "A1"), 2.);
    assert!(e.set_cell_input(0, 2, 3, "99").is_err());
    let bytes = write_xlsx(e.workbook()).unwrap();
    assert!(Package::read_all(&bytes)
        .text(SALES)
        .contains(r#"t="dataTable" ref="C2:D3" dt2D="0" dtr="0" r1="A1""#));
    let mut e = open(&bytes, "column.xlsx");
    e.set_cell_input(0, 1, 1, "9").unwrap();
    assert_eq!(number(&e, 0, "C2"), 27.);
    let mut e = book(&[
        ("A1", "2"),
        ("B2", "=A1*3"),
        ("B3", "=A1+10"),
        ("C1", "4"),
        ("D1", "5"),
    ]);
    e.create_data_table(0, area, Some((0, 0)), None).unwrap();
    assert_eq!(number(&e, 0, "D2"), 15.);
    assert_eq!(number(&e, 0, "C3"), 14.);
    let bytes = write_xlsx(e.workbook()).unwrap();
    assert!(Package::read_all(&bytes)
        .text(SALES)
        .contains(r#"dt2D="0" dtr="1" r1="A1""#));
}

fn two() -> EditSession {
    let mut e = book(&[
        ("A1", "2"),
        ("A2", "3"),
        ("A3", "=A1*10"),
        ("C1", "=A3+A2"),
        ("D1", "4"),
        ("E1", "5"),
        ("C2", "1"),
        ("C3", "7"),
        ("F1", "=SUM(D2:E3)"),
    ]);
    e.create_data_table(
        0,
        parse_range_ref("C1:E3").unwrap(),
        Some((0, 0)),
        Some((1, 0)),
    )
    .unwrap();
    e
}

#[test]
fn ods_picture_and_data_table_operation_can_share_a_cell() {
    let mut edit = two();
    let at = parse_cell_ref("D2").unwrap();
    let png: &[u8] = b"\x89PNG\r\n\x1a\npicture";
    edit.insert_picture(0, at, "Result", png.to_vec(), (32, 32))
        .unwrap();
    let bytes = write_ods(edit.workbook()).unwrap();
    let mut reopened = open(&bytes, "picture.ods");
    let images = &reopened.workbook().sheets[0].images;
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].anchor.from_row, images[0].anchor.from_col), at);
    assert_eq!(&*images[0].picture.as_ref().unwrap().bytes, png);
    reopened.set_cell_input(0, 0, 3, "8").unwrap();
    assert_eq!(number(&reopened, 0, "D2"), 81.);
    assert_eq!(number(&reopened, 0, "F1"), 276.);
}

#[test]
fn native_two_input_table_survives_both_writers_and_updates_dependents() {
    let e = two();
    assert_eq!(number(&e, 0, "F1"), 196.);
    let bytes = write_xlsx(e.workbook()).unwrap();
    let xml = Package::read_all(&bytes);
    let xml = xml.text(SALES);
    assert_eq!(xml.matches(r#"t="dataTable""#).count(), 1);
    assert!(xml.contains(r#"<f t="dataTable" ref="D2:E3" dt2D="1" dtr="1" r1="A1" r2="A2"/>"#));
    assert!(!xml.contains("TABLE("));
    // A rebuild has no original XML to copy, but still writes this native table.
    let mut rebuilt =
        jadawel_core::parse_bytes(&bytes, Some("table.xlsx"), &Default::default()).unwrap();
    rebuilt.forget_source();
    assert!(jadawel_core::losses::losses_on_save(&rebuilt).is_empty());
    let rebuilt = Package::read_all(&write_xlsx(&rebuilt).unwrap());
    assert!(rebuilt
        .text(SALES)
        .contains(r#"<f t="dataTable" ref="D2:E3" dt2D="1" dtr="1" r1="A1" r2="A2"/>"#));
    let ods = write_ods(e.workbook()).unwrap();
    assert_eq!(
        Package::read_all(&ods)
            .text("content.xml")
            .matches("MULTIPLE.OPERATIONS(")
            .count(),
        4
    );
    for mut reopened in [open(&bytes, "table.xlsx"), open(&ods, "table.ods")] {
        reopened.set_cell_input(0, 0, 3, "8").unwrap();
        assert_eq!(number(&reopened, 0, "D2"), 81.);
        assert_eq!(number(&reopened, 0, "E3"), 57.);
        assert_eq!(number(&reopened, 0, "F1"), 276.);
        assert_eq!(number(&reopened, 0, "C1"), 23.);
        let saved = write_xlsx(reopened.workbook()).unwrap();
        assert_eq!(
            Package::read_all(&saved)
                .text(SALES)
                .matches(r#"t="dataTable""#)
                .count(),
            1
        );
        assert!(reopened.undo());
        assert_eq!(number(&reopened, 0, "F1"), 196.);
    }
}

#[test]
fn manual_refresh_timeout_and_bad_inputs_do_not_corrupt_tables() {
    let mut e = two();
    e.set_calculation(Calculation {
        mode: Mode::AutoNoTable,
        ..Default::default()
    })
    .unwrap();
    e.set_cell_input(0, 0, 3, "8").unwrap();
    assert_eq!(number(&e, 0, "D2"), 41.);
    e.recalculate_with_date(None).unwrap();
    assert_eq!(number(&e, 0, "D2"), 81.);
    e.set_eval_limits(EvalLimits {
        max_steps: 2,
        ..Default::default()
    });
    assert!(e.recalculate_with_date(None).unwrap().timed_out);
    assert_eq!(number(&e, 0, "D2"), 81.);
    let revision = e.revision();
    assert!(e
        .create_data_table(0, parse_range_ref("C1:E3").unwrap(), None, None)
        .is_err());
    assert_eq!(e.revision(), revision);
}

#[test]
fn goal_preview_cancel_failure_and_acceptance_preserve_history() {
    let mut e = book(&[("A1", "0"), ("B1", "=A1^2"), ("C1", "=B1+1"), ("D1", "42")]);
    assert!(e.undo());
    let revision = e.revision();
    let preview = e.goal_seek(0, (0, 2), 26., (0, 0)).unwrap().unwrap();
    assert!((preview.input.abs() - 5.).abs() < 1e-7);
    assert_eq!(number(&e, 0, "A1"), 0.);
    assert!(e.goal_seek(0, (0, 1), -1., (0, 0)).unwrap().is_none());
    assert_eq!(e.revision(), revision);
    assert!(e.can_redo());
    e.accept_goal(preview).unwrap();
    assert!((number(&e, 0, "C1") - 26.).abs() < 1e-7);
    assert!(e.accept_goal(preview).is_err());
    assert!(e.undo());
    assert_eq!(number(&e, 0, "A1"), 0.);
    assert!(e.redo());
    assert!((number(&e, 0, "C1") - 26.).abs() < 1e-7);
}

#[test]
fn scenario_inputs_follow_only_the_shifted_cells() {
    let mut e = book(&[("A1", "2"), ("A2", "3")]);
    let plan = Scenario {
        name: "Trial".into(),
        comment: String::new(),
        inputs: vec![((0, 0), "5".into()), ((1, 0), "6".into())],
    };
    e.save_scenario(0, None, plan.clone()).unwrap();
    let mut e = open(&write_xlsx(e.workbook()).unwrap(), "plan.xlsx");
    let first = parse_range_ref("A1").unwrap();
    e.shift_cells(0, first, false, false).unwrap();
    assert!(e.undo());
    assert_eq!(e.workbook().sheets[0].scenarios[0], plan);
    assert!(e.redo());
    e.shift_cells(0, first, true, false).unwrap();
    let mut saved = open(&write_xlsx(e.workbook()).unwrap(), "shifted.xlsx");
    for edit in [&mut e, &mut saved] {
        edit.apply_scenario(0, 0).unwrap();
        assert_eq!(number(edit, 0, "B1"), 5.);
        assert_eq!(number(edit, 0, "A3"), 6.);
        edit.shift_cells(0, parse_range_ref("A3").unwrap(), true, true)
            .unwrap();
        assert!(edit.workbook().sheets[0].scenarios.is_empty());
        assert!(edit.undo());
        assert_eq!(edit.workbook().sheets[0].scenarios[0].inputs.len(), 2);
    }
}

#[test]
fn scenario_edit_apply_summary_and_delete_round_trip() {
    let mut e = book(&[("A1", "2"), ("A2", "3"), ("B1", "=A1*A2")]);
    let plan = |name: &str, n: &str| Scenario {
        name: name.into(),
        comment: "Plan & \"عرض\"".into(),
        inputs: vec![((0, 0), n.into()), ((1, 0), "4".into())],
    };
    e.save_scenario(0, None, plan("A", "5")).unwrap();
    assert!(e.save_scenario(0, None, plan("a", "7")).is_err());
    e.save_scenario(0, None, plan("B", "9")).unwrap();
    let mut e = open(&write_xlsx(e.workbook()).unwrap(), "plans.xlsx");
    assert_eq!(e.workbook().sheets[0].scenarios[0], plan("A", "5"));
    e.save_scenario(0, Some(1), plan("عرض", "6")).unwrap();
    let mut e = open(&write_xlsx(e.workbook()).unwrap(), "plans.xlsx");
    assert_eq!(e.workbook().sheets[0].scenarios[1], plan("عرض", "6"));
    let summary = e.scenario_summary(0, &[(0, 1)], true).unwrap();
    assert!(e.workbook().sheets[summary].right_to_left);
    assert_eq!(number(&e, summary, "B7"), 6.);
    assert_eq!(number(&e, summary, "C7"), 20.);
    assert_eq!(number(&e, summary, "D7"), 24.);
    assert_eq!(number(&e, 0, "B1"), 6.);
    assert!(e.undo());
    e.apply_scenario(0, 1).unwrap();
    assert_eq!(number(&e, 0, "B1"), 24.);
    assert!(e.undo());
    assert_eq!(number(&e, 0, "B1"), 6.);
    e.delete_scenario(0, 1).unwrap();
    e.delete_scenario(0, 0).unwrap();
    assert!(!Package::read_all(&write_xlsx(e.workbook()).unwrap())
        .text(SALES)
        .contains("<scenarios"));
}

/// A scenario with one changed cell.
fn plan(at: &str, value: &str) -> Scenario {
    Scenario {
        name: "Plan".into(),
        comment: "".into(),
        inputs: vec![(parse_cell_ref(at).unwrap(), value.into())],
    }
}

/// Before a table has its new values, a formula beside it can need something that is not known.
/// Once it has a result, nothing is missing.
#[test]
fn a_result_after_the_table_is_ready_is_a_result() {
    let mut e = book(&[("A1", "1"), ("C1", "=A1"), ("B2", "2"), ("B3", "5")]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    e.set_cell_input(0, 0, 5, "=IF(C2=B2,77,IFERROR(NOSUCHTHING(1),0))")
        .unwrap();
    assert_eq!(number(&e, 0, "F1"), 77.);
    e.save_scenario(0, None, plan("B2", "4")).unwrap();
    let summary = e.scenario_summary(0, &[(0, 5), (1, 2)], false).unwrap();
    for (cell, wanted) in [("B6", 77.), ("C6", 77.), ("B7", 2.), ("C7", 4.)] {
        assert_eq!(number(&e, summary, cell), wanted, "{cell}");
    }
    assert!(e.undo());
    e.apply_scenario(0, 0).unwrap();
    assert_eq!(number(&e, 0, "F1"), 77.);
    assert_eq!(number(&e, 0, "C2"), 4.);
    assert!(e.recalc_report().unsupported_coords.is_empty());
    assert!(!e.recalc_report().incomplete());
    // One that has no result after all still counts.
    e.set_cell_input(0, 0, 5, "=IF(C2=B3,77,IFERROR(NOSUCHTHING(1),0))")
        .unwrap();
    assert!(e.recalc_report().unsupported_coords.contains(&(0, 0, 5)));
    assert_eq!(e.recalc_report().unsupported_cells, 1);
    assert!(e.scenario_summary(0, &[(0, 5)], false).is_err());
    assert!(e.scenario_summary(0, &[(1, 2)], false).is_ok());
}

/// The same for a table that reads another one, which is worked out after it.
#[test]
fn a_table_that_waits_for_another_one_has_a_result() {
    let mut e = book(&[
        ("A1", "1"),
        ("C1", "=IF(F2=E2,A1,IFERROR(NOSUCHTHING(1),0))"),
        ("B2", "2"),
        ("B3", "5"),
        ("F1", "=A1"),
        ("E2", "2"),
        ("E3", "5"),
    ]);
    for area in ["E1:F3", "B1:C3"] {
        let area = parse_range_ref(area).unwrap();
        e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    }
    assert_eq!(number(&e, 0, "C3"), 5.);
    e.save_scenario(0, None, plan("E2", "4")).unwrap();
    let summary = e.scenario_summary(0, &[(1, 2), (2, 2)], false).unwrap();
    for (cell, wanted) in [("B6", 2.), ("C6", 2.), ("B7", 5.), ("C7", 5.)] {
        assert_eq!(number(&e, summary, cell), wanted, "{cell}");
    }
    assert!(e.undo());
    e.apply_scenario(0, 0).unwrap();
    assert_eq!(number(&e, 0, "F2"), 4.);
    assert!(e.recalc_report().unsupported_coords.is_empty());
}

/// A cell of a table for which the formula has no result still counts, and only that one.
#[test]
fn a_cell_of_a_table_without_a_result_is_counted() {
    let mut e = book(&[
        ("A1", "1"),
        ("C1", "=IF(A1=5,IFERROR(NOSUCHTHING(1),0),A1)"),
        ("B2", "2"),
        ("B3", "5"),
    ]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    for _ in 0..2 {
        let found: Vec<_> = e.recalc_report().unsupported_coords.iter().collect();
        assert_eq!(found, [&(0, 2, 2)]);
        assert_eq!(e.recalc_report().unsupported_cells, 1);
        e.recalculate_with_date(None).unwrap();
    }
    e.save_scenario(0, None, plan("B2", "4")).unwrap();
    assert!(e.scenario_summary(0, &[(2, 2)], false).is_err());
    let summary = e.scenario_summary(0, &[(1, 2)], false).unwrap();
    assert_eq!(number(&e, summary, "C6"), 4.);
    assert!(e.undo());
    e.set_cell_input(0, 2, 1, "6").unwrap();
    assert_eq!(number(&e, 0, "C3"), 6.);
    assert!(e.recalc_report().unsupported_coords.is_empty());
}

/// What a cell shows if that is an error.
fn error(e: &EditSession, at: &str) -> Option<CellError> {
    let cell = e.workbook().sheets[0]
        .cells
        .get(&parse_cell_ref(at).unwrap());
    match cell.map(|cell| &cell.value) {
        Some(CellValue::Error(error)) => Some(*error),
        _ => None,
    }
}

/// Each of these cells has no result, and a summary of any of them is refused.
fn have_no_result(e: &mut EditSession, cells: &[&str], what: &str) {
    for at in cells {
        assert_eq!(error(e, at), Some(CellError::Unknown), "{at}: {what}");
        let at = parse_cell_ref(at).unwrap();
        let report = e.recalc_report();
        assert!(
            report.unsupported_coords.contains(&(0, at.0, at.1)),
            "{at:?}: {what}"
        );
        assert!(
            e.scenario_summary(0, &[at], false).is_err(),
            "{at:?}: {what}"
        );
    }
}

/// A formula that reads a cell of a table without a result has none either, also if it would be
/// content with an error there.
#[test]
fn what_reads_a_table_without_a_result_has_none() {
    let mut e = book(&[
        ("A1", "1"),
        ("C1", "=IF(A1=4,IFERROR(NOSUCHTHING(1),0),A1)"),
        ("B2", "2"),
        ("B3", "5"),
    ]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    for (row, text) in [
        (0, "=IF(IFERROR(C2,B2)=B2,77,IFERROR(NOSUCHTHING(1),0))"),
        (1, "=IFERROR(F1,1)"),
        (2, "=IFERROR(SUM(C2:C3),1)"),
        (3, "=IFERROR(C3,1)"),
    ] {
        e.set_cell_input(0, row, 5, text).unwrap();
    }
    assert_eq!(number(&e, 0, "F1"), 77.);
    assert_eq!(number(&e, 0, "F3"), 7.);
    e.save_scenario(0, None, plan("B2", "4")).unwrap();
    for at in [(1, 2), (0, 5), (1, 5), (2, 5)] {
        assert!(e.scenario_summary(0, &[at], false).is_err(), "{at:?}");
    }
    // Nothing of this one comes from that cell.
    let summary = e.scenario_summary(0, &[(3, 5)], false).unwrap();
    assert_eq!(number(&e, summary, "C6"), 5.);
    assert!(e.undo());
    e.apply_scenario(0, 0).unwrap();
    // The second time the cell shows the same as before.
    for round in ["first", "again", "once more"] {
        have_no_result(&mut e, &["C2", "F1", "F2", "F3"], round);
        assert_eq!(e.recalc_report().unsupported_cells, 4, "{round}");
        assert_eq!(number(&e, 0, "F4"), 5., "{round}");
        e.recalculate_with_date(None).unwrap();
    }
    // With another number all of them have a result.
    e.save_scenario(0, Some(0), plan("B2", "6")).unwrap();
    assert!(e.scenario_summary(0, &[(0, 5)], false).is_err());
    e.apply_scenario(0, 0).unwrap();
    for (cell, wanted) in [("C2", 6.), ("F1", 77.), ("F2", 77.), ("F3", 11.)] {
        assert_eq!(number(&e, 0, cell), wanted, "{cell}");
    }
    assert!(e.recalc_report().unsupported_coords.is_empty());
    let summary = e.scenario_summary(0, &[(0, 5), (2, 5)], false).unwrap();
    assert_eq!(number(&e, summary, "C6"), 77.);
    assert_eq!(number(&e, summary, "C7"), 11.);
}

/// The same for a table that reads another one, whichever of them comes first.
#[test]
fn a_table_that_reads_one_without_a_result_has_none() {
    // Where the first table is, and the second one.
    for (one, two) in [(["B", "C"], ["E", "F"]), (["E", "F"], ["B", "C"])] {
        for (source, header) in [
            // It reads a cell of the first table, its headers come from there, or both.
            ("=IFERROR(#2,0)+G1", "10"),
            ("=IFERROR(G1,0)", "=#2"),
            ("=IFERROR(G1,0)", "=IFERROR(#2,0)"),
            ("=IFERROR(#2,0)+IFERROR(G1,0)", "=#2"),
        ] {
            let what = format!("{one:?}, {source}, {header}");
            let place = |text: &str| text.replace('#', one[1]);
            let mut e = book(&[
                ("A1", "1"),
                ("G1", "1"),
                (
                    &*format!("{}1", one[1]),
                    "=IF(A1=4,IFERROR(NOSUCHTHING(1),0),A1)",
                ),
                (&*format!("{}2", one[0]), "2"),
                (&*format!("{}3", one[0]), "5"),
            ]);
            let area = parse_range_ref(&format!("{}1:{}3", one[0], one[1])).unwrap();
            e.create_data_table(0, area, None, Some((0, 0))).unwrap();
            let (r, c) = parse_cell_ref(&format!("{}1", two[1])).unwrap();
            e.set_cell_input(0, r, c, &place(source)).unwrap();
            e.set_cell_input(0, 1, c - 1, &place(header)).unwrap();
            e.set_cell_input(0, 2, c - 1, "20").unwrap();
            let area = parse_range_ref(&format!("{}1:{}3", two[0], two[1])).unwrap();
            e.create_data_table(0, area, None, Some((0, 6))).unwrap();
            let result = format!("{}2", two[1]);
            e.set_cell_input(0, 0, 7, &format!("=IFERROR({result},1)"))
                .unwrap();
            let before = number(&e, 0, &result);
            assert_eq!(number(&e, 0, "H1"), before, "{what}");
            assert!(e.recalc_report().unsupported_coords.is_empty(), "{what}");
            let changing = format!("{}2", one[0]);
            e.save_scenario(0, None, plan(&changing, "4")).unwrap();
            assert!(e.scenario_summary(0, &[(1, c)], false).is_err(), "{what}");
            assert!(e.scenario_summary(0, &[(0, 7)], false).is_err(), "{what}");
            e.apply_scenario(0, 0).unwrap();
            let first = format!("{}2", one[1]);
            for _ in 0..2 {
                have_no_result(&mut e, &[&first, &result, "H1"], &what);
                e.recalculate_with_date(None).unwrap();
            }
            let (r, col) = parse_cell_ref(&changing).unwrap();
            e.set_cell_input(0, r, col, "2").unwrap();
            assert_eq!(number(&e, 0, &result), before, "{what}");
            assert_eq!(number(&e, 0, "H1"), before, "{what}");
            assert!(e.recalc_report().unsupported_coords.is_empty(), "{what}");
        }
    }
}

/// A function that is not there gives an error that says so, which is no result for the others.
#[test]
fn a_table_with_an_unknown_name_has_no_result_for_others() {
    let mut e = book(&[
        ("A1", "1"),
        ("C1", "=IF(A1=4,NOSUCHTHING(1),A1)"),
        ("B2", "2"),
        ("B3", "5"),
    ]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    e.set_cell_input(0, 0, 5, "=IFERROR(C2,1)").unwrap();
    assert_eq!(number(&e, 0, "F1"), 2.);
    e.set_cell_input(0, 1, 1, "4").unwrap();
    assert_eq!(error(&e, "C2"), Some(CellError::Name));
    have_no_result(&mut e, &["F1"], "another name");
    // While tables wait, what reads them still knows that there is no result.
    e.set_calculation(Calculation {
        mode: Mode::AutoNoTable,
        ..Default::default()
    })
    .unwrap();
    e.set_cell_input(0, 8, 8, "1").unwrap();
    assert_eq!(error(&e, "C2"), Some(CellError::Name));
    assert_eq!(error(&e, "F1"), Some(CellError::Unknown));
    assert!(e.recalc_report().unsupported_coords.contains(&(0, 0, 5)));
}

/// The results of a file count for a formula that is not known here, as long as nothing changed
/// for them.
#[test]
fn a_table_of_a_file_counts_until_its_numbers_change() {
    let mut e = book(&[("A1", "1"), ("C1", "=A1"), ("B2", "2"), ("B3", "5")]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    assert_eq!(file.text(SALES).matches("<f>A1</f>").count(), 1);
    let file = file.replace(SALES, "<f>A1</f>", "<f>NOSUCHTHING(A1)</f>");
    let mut e = open(&file.bytes(), "table.xlsx");
    e.set_cell_input(0, 0, 5, "=C2*10").unwrap();
    for _ in 0..2 {
        assert_eq!(number(&e, 0, "F1"), 20.);
        assert_eq!(number(&e, 0, "C2"), 2.);
        assert!(!e.recalc_report().unsupported_coords.contains(&(0, 0, 5)));
        e.save_scenario(0, None, plan("B2", "4")).unwrap();
        assert!(e.scenario_summary(0, &[(0, 5)], false).is_err());
        e.apply_scenario(0, 0).unwrap();
        // It keeps its number, which is that of another header.
        assert_eq!(number(&e, 0, "C2"), 2.);
        have_no_result(&mut e, &["F1"], "another header");
        e.set_cell_input(0, 1, 1, "2").unwrap();
        e.delete_scenario(0, 0).unwrap();
    }
}

/// Something beside a table can also have its result from the file. That result belongs to one of
/// the table that is out of date, although the table shows the same number as before.
#[test]
fn a_result_of_a_file_beside_an_old_table_is_old_as_well() {
    let later = |e: &mut EditSession| {
        e.set_cell_input(0, 0, 6, "=F1+1").unwrap();
        for (at, text) in [("K1", "=F1+A1"), ("J2", "3"), ("J3", "4")] {
            let (r, c) = parse_cell_ref(at).unwrap();
            e.set_cell_input(0, r, c, text).unwrap();
        }
        let area = parse_range_ref("J1:K3").unwrap();
        e.create_data_table(0, area, None, Some((0, 0))).unwrap();
        e.set_cell_input(0, 0, 11, "=K2+1").unwrap();
    };
    let marked = |e: &EditSession, at: &str| {
        let (r, c) = parse_cell_ref(at).unwrap();
        e.old_result(0, r, c).is_some()
    };
    let place = |at: &str| parse_cell_ref(at).unwrap();
    for is_saved in [true, false] {
        let mut e = book(&[
            ("A1", "1"),
            ("A2", "7"),
            ("C1", "=A1"),
            ("B2", "2"),
            ("B3", "5"),
            ("M1", "=A2"),
            ("O1", "=M1+1"),
        ]);
        let area = parse_range_ref("B1:C3").unwrap();
        e.create_data_table(0, area, None, Some((0, 0))).unwrap();
        e.set_cell_input(0, 0, 5, "=C2*10").unwrap();
        if is_saved {
            later(&mut e);
        }
        let file = Package::read_all(&write_xlsx(e.workbook()).unwrap())
            .replace(SALES, "<f>A1</f>", "<f>NOSUCHTHING(A1)</f>")
            .replace(SALES, "<f>A2</f>", "<f>NOSUCHTHING(A2)</f>");
        let mut e = open(&file.bytes(), "beside.xlsx");
        if !is_saved {
            later(&mut e);
        }
        let all = [("C2", 2.), ("F1", 20.), ("G1", 21.), ("K2", 23.)];
        let is_good = |e: &EditSession| {
            for (at, wanted) in all.into_iter().chain([("L1", 24.), ("O1", 8.)]) {
                assert_eq!(number(e, 0, at), wanted, "{at}, {is_saved}");
                assert!(!marked(e, at), "{at}, {is_saved}");
            }
        };
        let is_old = |e: &mut EditSession, what: &str| {
            for (at, kept) in all {
                assert_eq!(number(e, 0, at), kept, "{at}: {what}, {is_saved}");
                assert!(marked(e, at), "{at}: {what}, {is_saved}");
            }
            let has_none = error(e, "L1") == Some(CellError::Unknown);
            assert!(has_none || marked(e, "L1"), "{what}, {is_saved}");
            for at in ["C2", "F1", "G1", "K2", "L1"] {
                let refused = e.scenario_summary(0, &[place(at)], false).is_err();
                assert!(refused, "{at}: {what}, {is_saved}");
            }
            // The formula of this one is not known either, but nothing changed for it.
            assert!(!marked(e, "M1") && !marked(e, "O1"), "{what}, {is_saved}");
            let summary = e.scenario_summary(0, &[place("O1")], false).unwrap();
            assert_eq!(number(e, summary, "C6"), 8.);
            assert!(e.undo());
        };
        for _ in 0..2 {
            is_good(&e);
            e.save_scenario(0, None, plan("B2", "4")).unwrap();
            for at in ["F1", "G1", "K2", "L1"] {
                let refused = e.scenario_summary(0, &[place(at)], false).is_err();
                assert!(refused, "{at}, {is_saved}");
            }
            e.apply_scenario(0, 0).unwrap();
            is_old(&mut e, "applied");
            e.set_cell_input(0, 8, 8, "1").unwrap();
            is_old(&mut e, "after another edit");
            // The file says so as well.
            let mut again = open(&write_xlsx(e.workbook()).unwrap(), "again.xlsx");
            is_old(&mut again, "opened again");
            again.set_cell_input(0, 8, 8, "2").unwrap();
            is_old(&mut again, "edited after that");
            again.set_cell_input(0, 0, 2, "=A1").unwrap();
            for (at, wanted) in [("C2", 4.), ("F1", 40.), ("G1", 41.), ("K2", 43.)] {
                assert_eq!(number(&again, 0, at), wanted, "{at}, {is_saved}");
                assert!(!marked(&again, at), "{at}, {is_saved}");
            }
            assert_eq!(number(&again, 0, "L1"), 44., "{is_saved}");
            // And while tables wait.
            for mode in [Mode::AutoNoTable, Mode::Automatic] {
                let options = Calculation {
                    mode,
                    ..Default::default()
                };
                e.set_calculation(options).unwrap();
                e.set_cell_input(0, 8, 8, "3").unwrap();
                is_old(&mut e, "while tables wait");
            }
            e.set_cell_input(0, 1, 1, "2").unwrap();
            e.delete_scenario(0, 0).unwrap();
        }
        is_good(&e);
    }
}

/// `#NAME?` can be the result of a formula with that error in it. Only the calculation knows
/// whether it is, so the cell remembers that for the time when tables wait.
#[test]
fn a_name_error_in_a_table_can_be_its_result() {
    let waiting = |e: &mut EditSession, is_waiting: bool| {
        let mode = if is_waiting {
            Mode::AutoNoTable
        } else {
            Mode::Automatic
        };
        let options = Calculation {
            mode,
            ..Default::default()
        };
        e.set_calculation(options).unwrap();
        e.set_cell_input(0, 8, 8, "1").unwrap();
    };
    let mut e = book(&[("A1", "1"), ("C1", "=A1"), ("B2", "4"), ("B3", "5")]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    e.set_cell_input(0, 0, 5, "=IFERROR(C2,1)").unwrap();
    for _ in 0..2 {
        e.set_cell_input(0, 0, 2, "=IF(A1=4,#NAME?,A1)").unwrap();
        for is_waiting in [false, true] {
            waiting(&mut e, is_waiting);
            let mut again = open(&write_xlsx(e.workbook()).unwrap(), "name.xlsx");
            again.set_cell_input(0, 8, 8, "2").unwrap();
            for e in [&e, &again] {
                assert_eq!(error(e, "C2"), Some(CellError::Name), "{is_waiting}");
                assert_eq!(number(e, 0, "F1"), 1., "{is_waiting}");
                assert!(e.recalc_report().unsupported_coords.is_empty());
            }
        }
        waiting(&mut e, false);
        e.set_cell_input(0, 0, 2, "=IF(A1=4,NOSUCHTHING(1),A1)")
            .unwrap();
        for is_waiting in [false, true] {
            waiting(&mut e, is_waiting);
            let mut again = open(&write_xlsx(e.workbook()).unwrap(), "name.xlsx");
            again.set_cell_input(0, 8, 8, "2").unwrap();
            for e in [&mut e, &mut again] {
                assert_eq!(error(e, "C2"), Some(CellError::Name), "{is_waiting}");
                have_no_result(e, &["F1"], "an unknown function");
            }
        }
        waiting(&mut e, false);
        e.set_cell_input(0, 1, 1, "2").unwrap();
        assert_eq!(number(&e, 0, "F1"), 2.);
        assert!(e.recalc_report().unsupported_coords.is_empty());
        e.set_cell_input(0, 1, 1, "4").unwrap();
    }
}

/// Make an edit that no formula reads, while tables wait or not.
fn edit_beside(e: &mut EditSession, mode: Mode) {
    let options = Calculation {
        mode,
        ..Default::default()
    };
    e.set_calculation(options).unwrap();
    e.set_cell_input(0, 8, 8, "1").unwrap();
}

fn save_and_open(e: &EditSession) -> EditSession {
    open(&write_xlsx(e.workbook()).unwrap(), "again.xlsx")
}

fn is_marked(e: &EditSession, at: &str) -> bool {
    let (r, c) = parse_cell_ref(at).unwrap();
    e.old_result(0, r, c).is_some()
}

/// Nobody takes what these cells show for a result.
fn do_not_count(e: &mut EditSession, cells: &[&str], what: &str) {
    for at in cells {
        let has_none = error(e, at) == Some(CellError::Unknown);
        assert!(has_none || is_marked(e, at), "{at}: {what}");
        let at = parse_cell_ref(at).unwrap();
        let refused = e.scenario_summary(0, &[at], false).is_err();
        assert!(refused, "{at:?}: {what}");
    }
}

/// While a table tries a number, its formula can read a cell that it does not read otherwise. If
/// that one has no result, the older one of the table is out of date.
#[test]
fn a_table_reads_an_old_one_only_while_it_tries_a_number() {
    for (one, two) in [(["B", "C"], ["J", "K"]), (["J", "K"], ["B", "C"])] {
        for (source, between) in [
            ("=IF(H1=1,0,#2*10)", "0"),
            ("=M1", "=IF(H1=1,0,#2*10)"),
            ("=SUM(M1:M2)", "=IF(H1=1,0,N1)"),
        ] {
            let what = format!("{one:?}, {source}, {between}");
            let (c1, c2) = (format!("{}1", one[1]), format!("{}2", one[1]));
            let (k1, k2) = (format!("{}1", two[1]), format!("{}2", two[1]));
            let place = |text: &str| text.replace('#', one[1]);
            let mut e = book(&[
                ("A1", "1"),
                (&*c1, "=A1"),
                (&*format!("{}2", one[0]), "2"),
                (&*format!("{}3", one[0]), "5"),
                ("H1", "1"),
                ("N1", &*place("=#2*10")),
                ("M1", &*place(between)),
                (&*k1, &*place(source)),
                (&*format!("{}2", two[0]), "2"),
                (&*format!("{}3", two[0]), "3"),
            ]);
            for (columns, input) in [(one, (0, 0)), (two, (0, 7))] {
                let area = format!("{}1:{}3", columns[0], columns[1]);
                let area = parse_range_ref(&area).unwrap();
                e.create_data_table(0, area, None, Some(input)).unwrap();
            }
            e.set_cell_input(0, 0, 11, &format!("={k2}+1")).unwrap();
            assert_eq!(number(&e, 0, "L1"), 21., "{what}");
            let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
            let file = file.replace(SALES, "<f>A1</f>", "<f>NOSUCHTHING(A1)</f>");
            let mut e = open(&file.bytes(), "two.xlsx");
            let header = parse_cell_ref(&format!("{}2", one[0])).unwrap();
            for _ in 0..2 {
                // Nothing changed for it yet.
                edit_beside(&mut e, Mode::Automatic);
                for (at, wanted) in [(&*c2, 2.), (&*k2, 20.), ("L1", 21.)] {
                    assert_eq!(number(&e, 0, at), wanted, "{at}: {what}");
                    assert!(!is_marked(&e, at), "{at}: {what}");
                }
                let changed = plan(&format!("{}2", one[0]), "4");
                e.save_scenario(0, None, changed).unwrap();
                let refused = e.scenario_summary(0, &[(0, 11)], false).is_err();
                assert!(refused, "{what}");
                e.apply_scenario(0, 0).unwrap();
                for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Automatic] {
                    edit_beside(&mut e, mode);
                    assert_eq!(number(&e, 0, &k1), 0., "{what}");
                    do_not_count(&mut e, &[&c2, &k2, "L1"], &what);
                    let mut again = save_and_open(&e);
                    edit_beside(&mut again, mode);
                    do_not_count(&mut again, &[&c2, &k2, "L1"], &what);
                    // With a formula that is known, all of them have a result.
                    edit_beside(&mut again, Mode::Automatic);
                    let (r, c) = parse_cell_ref(&c1).unwrap();
                    again.set_cell_input(0, r, c, "=A1").unwrap();
                    for (at, wanted) in [(&*c2, 4.), (&*k2, 40.), ("L1", 41.)] {
                        assert_eq!(number(&again, 0, at), wanted, "{at}: {what}");
                        assert!(!is_marked(&again, at), "{at}: {what}");
                    }
                    assert!(again.recalc_report().unsupported_coords.is_empty());
                }
                e.delete_scenario(0, 0).unwrap();
                e.set_cell_input(0, header.0, header.1, "2").unwrap();
            }
        }
    }
}

/// A value in the place of a formula is the same for every number that a table tries, also if it is
/// the one that the formula had.
#[test]
fn a_table_of_a_file_is_old_once_a_formula_that_it_needs_is_gone() {
    for (source, between) in [("M1", "1"), ("N1", "=M1")] {
        let mut e = book(&[
            ("A1", "1"),
            ("M1", "=A1"),
            ("N1", between),
            ("K9", "=A1"),
            ("C1", &*format!("={source}*10")),
            ("B2", "2"),
        ]);
        let area = parse_range_ref("B1:C2").unwrap();
        e.create_data_table(0, area, None, Some((0, 0))).unwrap();
        e.set_cell_input(0, 0, 5, "=C2+1").unwrap();
        let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
        let old = format!("<f>{source}*10</f>");
        assert_eq!(file.text(SALES).matches(&*old).count(), 1);
        let new = format!("<f>NOSUCHTHING({source})</f>");
        let mut e = open(&file.replace(SALES, &old, &new).bytes(), "gone.xlsx");
        let counts = |e: &EditSession, what: &str| {
            for (at, wanted) in [("C2", 20.), ("F1", 21.)] {
                assert_eq!(number(e, 0, at), wanted, "{at}: {source}, {what}");
                assert!(!is_marked(e, at), "{at}: {source}, {what}");
            }
        };
        edit_beside(&mut e, Mode::Automatic);
        counts(&e, "untouched");
        // The table does not read this one.
        e.set_cell_input(0, 8, 10, "1").unwrap();
        counts(&e, "another formula");
        e.set_cell_input(0, 0, 12, "1").unwrap();
        assert_eq!(number(&e, 0, "C1"), 10.);
        do_not_count(&mut e, &["C2", "F1"], source);
        assert!(e.undo());
        counts(&e, "undone");
        e.set_cell_input(0, 0, 12, "1").unwrap();
        for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Automatic] {
            edit_beside(&mut e, mode);
            do_not_count(&mut e, &["C2", "F1"], source);
            let mut again = save_and_open(&e);
            edit_beside(&mut again, mode);
            do_not_count(&mut again, &["C2", "F1"], source);
        }
    }
}

/// A file can leave out a cell of a table. Then there is no result either, and none of the others
/// is less known for it.
#[test]
fn a_cell_that_a_table_does_not_have_is_no_result() {
    let mut e = book(&[("A1", "1"), ("C1", "=A1"), ("B2", "2"), ("B3", "5")]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    let text = file.text(SALES);
    let start = text.find("<c r=\"C3\"").unwrap();
    let end = start + text[start..].find("</c>").unwrap() + "</c>".len();
    let gone = text[start..end].to_owned();
    let file = file
        .replace(SALES, &gone, "")
        .replace(SALES, "<f>A1</f>", "<f>NOSUCHTHING(A1)</f>");
    let mut e = open(&file.bytes(), "gap.xlsx");
    for (row, text) in ["=C3+1", "=SUM(C2:C3)", "=C2*10"].iter().enumerate() {
        e.set_cell_input(0, row as u32, 5, text).unwrap();
    }
    for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Automatic] {
        for _ in 0..2 {
            edit_beside(&mut e, mode);
            have_no_result(&mut e, &["F1", "F2"], "no cell");
            assert!(e.scenario_summary(0, &[(2, 2)], false).is_err());
            assert!(!e.workbook().sheets[0].cells.contains_key(&(2, 2)));
            assert_eq!(number(&e, 0, "F3"), 20.);
            assert!(!is_marked(&e, "F3"));
            e = save_and_open(&e);
        }
    }
    edit_beside(&mut e, Mode::Automatic);
    e.set_cell_input(0, 0, 2, "=A1").unwrap();
    for (at, wanted) in [("C3", 5.), ("F1", 6.), ("F2", 7.), ("F3", 20.)] {
        assert_eq!(number(&e, 0, at), wanted, "{at}");
    }
    assert!(e.recalc_report().unsupported_coords.is_empty());
}

/// A small file can leave out most cells of many tables. Together they take no more room than the
/// work of a calculation allows, and without that everything stays as it is.
#[test]
fn many_cells_that_tables_do_not_have_take_their_share_of_the_work() {
    for (tables, is_late) in [(2, false), (128, true)] {
        let mut wb = book(&[("A1", "1")]).workbook().clone();
        wb.calculation.mode = Mode::AutoNoTable;
        for table in 0..tables {
            let col = 2 * table + 3;
            let body = MergedRange {
                start_row: 1,
                start_col: col,
                end_row: 4096,
                end_col: col,
            };
            let cells = [("A1*10", 0, None), ("TABLE(,A1)", 1, Some(body))];
            for (formula, row, array_range) in cells {
                let cell = Cell {
                    value: CellValue::Number(10.),
                    formula: Some(formula.into()),
                    array_range,
                    ..Cell::default()
                };
                wb.sheets[0].set_cell(row, col, cell);
            }
        }
        // Nothing is in the second row of the first table.
        let reader = Cell {
            value: CellValue::Number(7.),
            formula: Some("D3+A1".into()),
            ..Cell::default()
        };
        wb.sheets[0].set_cell(0, 1, reader);
        let cells = wb.sheets[0].cells.len();
        let limits = EvalLimits::default();
        let report = jadawel_core::recalculate_workbook(&mut wb, &limits).unwrap();
        assert_eq!(report.timed_out, is_late, "{tables}");
        assert!(report.steps_used >= 2 * 4095, "{tables}");
        assert!(report.steps_used <= limits.max_steps, "{tables}");
        assert_eq!(wb.sheets[0].cells.len(), cells, "{tables}");
        // It keeps the value of the file, and is no result.
        let at = (0, 0, 1);
        let value = &wb.sheets[0].cells[&(0, 1)].value;
        assert_eq!(value, &CellValue::Number(7.), "{tables}");
        assert!(report.old_results.contains_key(&at), "{tables}");
        assert_eq!(report.timed_out_coords.contains(&at), is_late, "{tables}");
    }
}

/// Tables with 4096 cells each, of which a file only has the first one, from the column K on.
fn with_sparse_tables(e: &EditSession, tables: u32, mode: Mode) -> EditSession {
    with_tables(e, tables, 4096, mode)
}

/// The same with this many cells in each.
fn with_tables(e: &EditSession, tables: u32, rows: u32, mode: Mode) -> EditSession {
    let mut wb = e.workbook().clone();
    wb.calculation.mode = mode;
    for table in 0..tables {
        let col = 2 * table + 10;
        let body = MergedRange {
            start_row: 1,
            start_col: col,
            end_row: rows,
            end_col: col,
        };
        let cells = [("A1*10", 0, None), ("TABLE(,A1)", 1, Some(body))];
        for (formula, row, array_range) in cells {
            let cell = Cell {
                value: CellValue::Number(10.),
                formula: Some(formula.into()),
                array_range,
                ..Cell::default()
            };
            wb.sheets[0].set_cell(row, col, cell);
        }
    }
    EditSession::from_workbook(wb)
}

/// What F1:F3 and G1 have.
fn results_in_f(e: &EditSession) -> [Option<f64>; 4] {
    ["F1", "F2", "F3", "G1"].map(|at| {
        let cell = e.workbook().sheets[0].cells.get(&parse_cell_ref(at)?)?;
        cell.value.as_f64()
    })
}

fn with_limit(e: &mut EditSession, max_steps: usize) {
    e.set_eval_limits(EvalLimits {
        max_steps,
        ..EvalLimits::default()
    });
}

const SPILLED: [(&str, &str); 6] = [
    ("A1", "0"),
    ("B2", "3"),
    ("B3", "9"),
    ("B4", "5"),
    ("F1", "=INDEX(B2:B4,A1)"),
    ("G1", "=SUM(F1:F3)"),
];

/// An edit takes the results out of their cells. Without room for the tables nothing is worked out
/// after that, and they come back.
#[test]
fn results_stay_in_their_cells_if_there_is_no_room_for_the_tables() {
    let all = [Some(3.), Some(9.), Some(5.), Some(17.)];
    let area = parse_range_ref("F1:F3");
    let range = |e: &EditSession| e.workbook().sheets[0].cells[&(0, 5)].array_range;
    let book = book(&SPILLED);
    assert_eq!((results_in_f(&book), range(&book)), (all, area));
    for (tables, mode, most) in [
        (128, Mode::AutoNoTable, EvalLimits::default().max_steps),
        (2, Mode::AutoNoTable, 5_000),
        (2, Mode::Automatic, 5_000),
    ] {
        let what = format!("{tables}, {mode:?}");
        let mut e = with_sparse_tables(&book, tables, mode);
        with_limit(&mut e, most);
        for input in ["1", "2"] {
            e.set_cell_input(0, 20, 0, input).unwrap();
            assert!(e.recalc_report().timed_out, "{what}");
            assert_eq!((results_in_f(&e), range(&e)), (all, area), "{what}");
            let bytes = write_xlsx(e.workbook()).unwrap();
            let file = Package::read_all(&bytes);
            assert!(file.text(SALES).contains(r#"ref="F1:F3""#), "{what}");
            e = open(&bytes, "sparse.xlsx");
            with_limit(&mut e, most);
            assert_eq!((results_in_f(&e), range(&e)), (all, area), "{what}: opened");
        }
        if tables > 2 {
            continue;
        }
        // What is typed over one of them stays, and the others come back after it.
        e.set_cell_input(0, 1, 5, "50").unwrap();
        assert_eq!(results_in_f(&e)[1..3], [Some(50.), None], "{what}");
        assert!(
            e.recalc_report().blocked_coords.contains(&(0, 0, 5)),
            "{what}"
        );
        e.set_cell_input(0, 1, 5, "").unwrap();
        assert_eq!(
            (results_in_f(&e), range(&e)),
            (all, area),
            "{what}: free again"
        );
        if mode == Mode::AutoNoTable {
            // With room for them there are new ones.
            with_limit(&mut e, 100_000);
            e.set_cell_input(0, 0, 0, "2").unwrap();
            assert!(!e.recalc_report().timed_out, "{what}");
            let new = [Some(9.), None, None, Some(9.)];
            assert_eq!(results_in_f(&e), new, "{what}");
        }
    }
}

/// Ten cells of a file, of which an edit takes the two in F2:F3 out for a moment. Then they only need
/// the two that there still may be, or one if F2 has a format and stays for that. The cell of the
/// formula itself is there all the time.
#[test]
fn results_come_back_if_there_is_room_for_just_the_cells_that_are_gone() {
    let book = with_sparse_tables(&book(&SPILLED), 1, Mode::AutoNoTable);
    for is_bold in [false, true] {
        let mut wb = book.workbook().clone();
        if is_bold {
            let mut style = wb.style(0).clone();
            style.font.bold = true;
            let id = wb.add_style(style);
            wb.sheets[0].get_cell_mut(1, 5).unwrap().style_id = id;
        }
        let file = write_xlsx(&wb).unwrap();
        for most in [10, 11] {
            let what = format!("{is_bold}, {most}");
            let limits = SecurityLimits {
                max_materialized_cells: most,
                ..Default::default()
            };
            let mut wb = parse_bytes(&file, Some("room.xlsx"), &limits).unwrap();
            wb.calculation.mode = Mode::AutoNoTable;
            assert_eq!(wb.sheets[0].cells.len(), 10, "{what}");
            let mut e = EditSession::from_workbook(wb);
            with_limit(&mut e, 4_000);
            e.set_cell_input(0, 20, 0, "1").unwrap();
            assert!(e.recalc_report().timed_out, "{what}");
            let count = e.workbook().sheets[0].cells.len();
            assert!(count <= most, "{what}: {count}");
            if most == 10 {
                // One is missing, and no part of a result is shown.
                assert_eq!(results_in_f(&e), [Some(3.), None, None, Some(17.)]);
                continue;
            }
            let all = [Some(3.), Some(9.), Some(5.), Some(17.)];
            assert_eq!(results_in_f(&e), all, "{what}");
            assert!(e.recalc_report().blocked_coords.is_empty(), "{what}");
            let again = Package::read_all(&write_xlsx(e.workbook()).unwrap());
            assert!(again.text(SALES).contains(r#"ref="F1:F3""#), "{what}");
        }
    }
}

/// Also beside a table that has all of its cells, and in the trials of one that is worked out: for
/// its empty header A1 is empty, so there F1 gets another size once more.
#[test]
fn all_passes_together_keep_to_the_limit_beside_a_table_with_all_cells() {
    let mut cells = SPILLED;
    cells[0].1 = "2";
    let book = book(&cells);
    let old = [Some(9.), None, None, Some(9.)];
    let new = [Some(3.), Some(9.), Some(5.), Some(17.)];
    assert_eq!(results_in_f(&book), old);
    for (mode, input) in [
        (Mode::AutoNoTable, "0"),
        (Mode::Automatic, "0"),
        (Mode::Automatic, "3"),
    ] {
        let what = format!("{mode:?}, {input}");
        let book = with_tables(&book, 1, 1, mode);
        let new = if input == "0" {
            new
        } else {
            [Some(5.), None, None, Some(5.)]
        };
        let calculate = |most: usize| {
            let mut e = EditSession::from_workbook(book.workbook().clone());
            with_limit(&mut e, most);
            e.set_cell_input(0, 0, 0, input).unwrap();
            let report = e.recalc_report();
            let found = results_in_f(&e);
            if !report.timed_out {
                assert!(report.steps_used <= most, "{what}: {most}");
                assert_eq!(found, new, "{what}: {most}");
            } else if mode == Mode::Automatic {
                assert_eq!(found, old, "{what}: {most}");
            } else {
                // Each has an old or a new result, and an old one says so.
                let is_old = |at| report.timed_out_coords.contains(&at);
                assert!(found[..3] == new[..3] || found[..3] == old[..3], "{most}");
                assert!(found[..3] == new[..3] || is_old((0, 0, 5)), "{most}");
                assert!(found[3] == new[3] || is_old((0, 0, 6)), "{most}");
            }
            (report.timed_out, report.steps_used)
        };
        let (is_late, steps) = calculate(100_000);
        assert!(!is_late, "{what}");
        assert_eq!(calculate(steps), (false, steps), "{what}");
        for most in 1..steps {
            assert!(calculate(most).0, "{what}: {most} of {steps}");
        }
    }
}

/// A result that gets another size takes two passes. Both of them share what there is, the cells that
/// the table does not have are counted once, and without room nothing changes.
#[test]
fn all_passes_together_keep_to_the_limit_beside_a_table_with_few_cells() {
    let mut cells = SPILLED;
    cells[0].1 = "2";
    let book = with_sparse_tables(&book(&cells), 1, Mode::AutoNoTable);
    let old = [Some(9.), None, None, Some(9.)];
    let new = [Some(3.), Some(9.), Some(5.), Some(17.)];
    assert_eq!(results_in_f(&book), old);
    let calculate = |most: usize| {
        let mut e = EditSession::from_workbook(book.workbook().clone());
        with_limit(&mut e, most);
        e.set_cell_input(0, 0, 0, "0").unwrap();
        assert_eq!(number(&e, 0, "A1"), 0.);
        let report = e.recalc_report();
        assert!(report.steps_used <= most, "{most}: {}", report.steps_used);
        if report.timed_out {
            assert_eq!(results_in_f(&e), old, "{most}");
            // Nobody takes them for the ones that belong to the new number.
            for at in [(0, 0, 5), (0, 0, 6)] {
                assert!(report.timed_out_coords.contains(&at), "{most}");
                assert!(report.old_results.contains_key(&at), "{most}");
            }
        } else {
            assert_eq!(results_in_f(&e), new, "{most}");
            assert!(report.steps_used > 4095, "{most}");
        }
        (report.timed_out, report.steps_used)
    };
    let (is_late, steps) = calculate(6_000);
    assert!(!is_late);
    // With as much as it takes it works, and with anything less it does not.
    assert_eq!(calculate(steps), (false, steps));
    for most in (4_090..steps).step_by(3).chain([steps - 1]) {
        assert!(calculate(most).0, "{most} of {steps}");
    }
}

/// A file can have `#NAME?` as the result of a table. It goes out of date like any other result,
/// and the next file says so.
#[test]
fn a_name_error_of_a_file_goes_out_of_date() {
    let formula = "IF(A1=2,#NAME?,A1)";
    let mut e = book(&[("A1", "1"), ("C1", &*format!("={formula}")), ("B2", "2")]);
    let area = parse_range_ref("B1:C2").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    e.set_cell_input(0, 0, 5, "=IFERROR(C2,1)").unwrap();
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    let old = format!("<f>{formula}</f>");
    assert_eq!(file.text(SALES).matches(&*old).count(), 1);
    let file = file.replace(SALES, &old, "<f>NOSUCHTHING(A1)</f>");
    let mut e = open(&file.bytes(), "name.xlsx");
    let counts = |e: &EditSession, what: &str| {
        assert_eq!(error(e, "C2"), Some(CellError::Name), "{what}");
        assert_eq!(number(e, 0, "F1"), 1., "{what}");
        assert!(!is_marked(e, "C2") && !is_marked(e, "F1"), "{what}");
        assert!(!e.recalc_report().unsupported_coords.contains(&(0, 0, 5)));
    };
    for _ in 0..2 {
        for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Automatic] {
            edit_beside(&mut e, mode);
            counts(&e, "untouched");
        }
        e.set_cell_input(0, 1, 1, "4").unwrap();
        for mode in [Mode::Automatic, Mode::AutoNoTable, Mode::Automatic] {
            edit_beside(&mut e, mode);
            let mut again = save_and_open(&e);
            for _ in 0..2 {
                edit_beside(&mut again, mode);
                for e in [&mut e, &mut again] {
                    assert_eq!(error(e, "C2"), Some(CellError::Name), "{mode:?}");
                    assert!(is_marked(e, "C2"), "{mode:?}");
                    do_not_count(e, &["C2", "F1"], "another header");
                }
                again = save_and_open(&again);
            }
            // A formula with that error in it gives the same as a result.
            edit_beside(&mut again, Mode::Automatic);
            again
                .set_cell_input(0, 0, 2, "=IF(A1=4,#NAME?,A1)")
                .unwrap();
            counts(&again, "a new result");
            assert!(again.recalc_report().unsupported_coords.is_empty());
            let mut again = save_and_open(&again);
            edit_beside(&mut again, mode);
            counts(&again, "opened with a new result");
            edit_beside(&mut again, Mode::Automatic);
            again.set_cell_input(0, 0, 2, "=A1").unwrap();
            assert_eq!(number(&again, 0, "C2"), 4.);
            assert_eq!(number(&again, 0, "F1"), 4.);
        }
        // The result of the file is that of this header.
        e.set_cell_input(0, 1, 1, "2").unwrap();
    }
}

/// A summary does not take the error of an unknown function in a table for its result, and it does
/// take the same error if the formula gives it.
#[test]
fn a_summary_tells_an_unknown_function_from_a_name_error() {
    let mut e = book(&[
        ("A1", "1"),
        ("C1", "=IF(A1=4,NOSUCHTHING(1),A1)"),
        ("B2", "2"),
        ("B3", "5"),
    ]);
    let area = parse_range_ref("B1:C3").unwrap();
    e.create_data_table(0, area, None, Some((0, 0))).unwrap();
    e.save_scenario(0, None, plan("B2", "4")).unwrap();
    assert!(e.scenario_summary(0, &[(1, 2)], false).is_err());
    let summary = e.scenario_summary(0, &[(2, 2)], false).unwrap();
    assert_eq!(number(&e, summary, "C6"), 5.);
    assert!(e.undo());
    // Also if the table already shows it, and while tables wait.
    e.apply_scenario(0, 0).unwrap();
    for mode in [Mode::Automatic, Mode::AutoNoTable] {
        edit_beside(&mut e, mode);
        assert_eq!(error(&e, "C2"), Some(CellError::Name));
        assert!(e.scenario_summary(0, &[(1, 2)], false).is_err());
        let mut again = save_and_open(&e);
        edit_beside(&mut again, mode);
        assert!(again.scenario_summary(0, &[(1, 2)], false).is_err());
    }
    edit_beside(&mut e, Mode::Automatic);
    e.set_cell_input(0, 0, 2, "=IF(A1=4,#NAME?,A1)").unwrap();
    let summary = e.scenario_summary(0, &[(1, 2)], false).unwrap();
    let found = &e.workbook().sheets[summary].cells[&(5, 2)].value;
    assert_eq!(found, &CellValue::Error(CellError::Name));
}

#[test]
fn forecast_creates_live_bounds_and_line_chart_in_one_edit() {
    for seasonality in [Some(2), None] {
        let mut e = book(&[
            ("A1", "1"),
            ("B1", "2"),
            ("A2", "2"),
            ("B2", "5"),
            ("A3", "3"),
            ("B3", "2"),
            ("A4", "4"),
            ("B4", "5"),
            ("A5", "5"),
            ("B5", "2"),
            ("A6", "6"),
            ("B6", "5"),
        ]);
        let spec = Forecast {
            timeline: parse_range_ref("A1:A6").unwrap(),
            values: parse_range_ref("B1:B6").unwrap(),
            end: 8.,
            confidence: 0.95,
            seasonality,
        };
        assert!(e
            .forecast_sheet(
                0,
                Forecast {
                    confidence: 1.,
                    ..spec
                },
                true
            )
            .is_err());
        let dest = e.forecast_sheet(0, spec, true).unwrap();
        assert_eq!(number(&e, dest, "A9"), 8.);
        let predicted = number(&e, dest, "C8");
        if seasonality.is_some() {
            assert!((predicted - 2.).abs() < 1e-6);
        }
        assert!(number(&e, dest, "D8") <= predicted && number(&e, dest, "E8") >= predicted);
        let reopened = open(&write_xlsx(e.workbook()).unwrap(), "forecast.xlsx");
        let sheet = &reopened.workbook().sheets[dest];
        assert!(sheet.right_to_left);
        assert_eq!(sheet.charts[0].kind, ChartKind::Line);
        assert_eq!(sheet.charts[0].series.len(), 4);
        assert!(sheet.cells[&(7, 2)]
            .formula
            .as_deref()
            .unwrap()
            .contains("FORECAST."));
        e.set_cell_input(0, 0, 1, "11").unwrap();
        assert_eq!(number(&e, dest, "B2"), 11.);
        assert!(e.undo());
        assert!(e.undo());
        assert_eq!(e.workbook().sheets.len(), 1);
    }
}
