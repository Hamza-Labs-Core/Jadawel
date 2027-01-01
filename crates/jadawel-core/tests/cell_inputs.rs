// SPDX-License-Identifier: MPL-2.0
//! Many cells that are typed as one edit get what typing them one by one gives.
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use jadawel_core::edit::{
    INPUT_HEADER_MESSAGE, INPUT_SPILL_MESSAGE, INPUT_TWICE_MESSAGE, PASTE_MERGE_MESSAGE,
};
use jadawel_core::model::MergedRange;
use jadawel_core::typing::{DateStyle, Region};
use jadawel_core::{
    Cell, CellInput, CellValue, CivilDate, Clip, EditSession, MetricTextMeasurer, PasteMode,
    PasteOptions, SecurityLimits, StylePatch, TableCreateOptions,
};

fn day() -> CivilDate {
    CivilDate::new(2026, 6, 15).unwrap()
}

fn at(row: u32, col: u32, raw: &str) -> CellInput<'_> {
    CellInput { row, col, raw }
}

fn book() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_region(Region {
        dates: DateStyle::from_pattern("dd/MM/yyyy"),
        has_decimal_comma: Some(false),
        thousands: None,
    });
    s.set_text_measurer(Arc::new(MetricTextMeasurer));
    s
}

fn put(s: &mut EditSession, cells: &[(u32, u32, &str)]) {
    for &(row, col, raw) in cells {
        s.set_cell_input_on(0, row, col, raw, day()).unwrap();
    }
}

fn format(s: &mut EditSession, area: (u32, u32, u32, u32), code: &str) {
    let patch = StylePatch {
        num_fmt_code: Some(Some(code.into())),
        ..Default::default()
    };
    let (row, col, last_row, last_col) = area;
    s.set_range_style(0, row, col, last_row, last_col, &patch)
        .unwrap();
}

/// A table with the columns `a` and `b` in A1:B3.
fn with_table() -> EditSession {
    let mut s = book();
    put(
        &mut s,
        &[
            (0, 0, "a"),
            (0, 1, "b"),
            (1, 0, "1"),
            (1, 1, "10%"),
            (2, 0, "2"),
            (2, 1, "20%"),
        ],
    );
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        ..Default::default()
    };
    s.create_table(0, 0, 0, 2, 1, options).unwrap();
    s
}

fn value(s: &EditSession, row: u32, col: u32) -> CellValue {
    let cell = s.workbook().sheets[0].get_cell(row, col);
    cell.map(|cell| cell.value.clone()).unwrap_or_default()
}

fn formula(s: &EditSession, row: u32, col: u32) -> String {
    let cell = s.workbook().sheets[0].get_cell(row, col).unwrap();
    cell.formula.as_deref().unwrap_or_default().to_owned()
}

fn assert_equal(one: &EditSession, other: &EditSession) {
    let (a, b) = (one.workbook(), other.workbook());
    let keys = |s: &EditSession| -> HashSet<(u32, u32)> {
        s.workbook().sheets[0].cells.keys().copied().collect()
    };
    assert_eq!(keys(one), keys(other));
    for at in keys(one) {
        let (x, y) = (&a.sheets[0].cells[&at], &b.sheets[0].cells[&at]);
        assert_eq!((&x.value, &x.formula), (&y.value, &y.formula), "{at:?}");
        assert_eq!(a.style(x.style_id), b.style(y.style_id), "{at:?}");
    }
    assert_eq!(a.sheets[0].tables, b.sheets[0].tables);
    let size = |s: &EditSession| {
        (
            s.workbook().sheets[0].max_row,
            s.workbook().sheets[0].max_col,
        )
    };
    assert_eq!(size(one), size(other));
}

/// Type the same in two workbooks, in one of them at once. Undo and redo of that are exact.
fn same_as_one_by_one(new: impl Fn() -> EditSession, inputs: &[CellInput<'_>]) -> EditSession {
    let mut each = new();
    for input in inputs {
        each.set_cell_input_on(0, input.row, input.col, input.raw, day())
            .unwrap();
    }
    let (mut s, untouched) = (new(), new());
    let revision = s.revision();
    s.set_cell_inputs_on(0, inputs, day()).unwrap();
    assert_equal(&s, &each);
    assert!(s.undo());
    assert_eq!(s.revision(), revision);
    assert_equal(&s, &untouched);
    assert!(s.redo());
    assert_equal(&s, &each);
    s
}

/// A refused edit leaves the cells, the tables, the report and the history alone.
fn refused(s: &mut EditSession, inputs: &[CellInput<'_>], message: &str) {
    let before = s.snapshot();
    let state = |s: &EditSession| {
        let report = s.recalc_report().evaluated_cells;
        (s.revision(), s.can_undo(), s.can_redo(), report)
    };
    let old = state(s);
    let error = s.set_cell_inputs_on(0, inputs, day()).unwrap_err();
    assert!(error.to_string().contains(message), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot()));
    assert_eq!(state(s), old);
    assert!(!s.confirm_range_edit(true).unwrap());
}

#[test]
fn everything_is_read_as_if_it_was_typed_alone() {
    let new = || {
        let mut s = book();
        put(&mut s, &[(0, 3, "'quoted"), (1, 3, "old"), (2, 3, "9")]);
        format(&mut s, (0, 4, 1, 4), "0%");
        format(&mut s, (0, 5, 0, 5), "@");
        s
    };
    let texts = [
        "42",
        "-1,234.5",
        "31/12/2025",
        "8:30",
        "٥٠",
        "١٬٠٠٠",
        "٣١/١٢/٢٠٢٥",
        "12.5 %",
        "TRUE",
        "#N/A",
        "00123",
        "a text",
        "'=HYPERLINK(\"https://evil.example\")",
        "'00123",
        "=TODAY()",
        "=A1*2",
        "=",
        "31/12/2025",
    ];
    let mut inputs: Vec<_> = (0..).zip(texts).map(|(row, raw)| at(row, 0, raw)).collect();
    inputs.extend([
        // Without the apostrophe, and without the cell.
        at(0, 3, ""),
        at(1, 3, ""),
        at(7, 7, ""),
        at(0, 4, "10"),
        at(1, 4, "0.1"),
        at(0, 5, "007"),
    ]);
    let s = same_as_one_by_one(new, &inputs);
    assert_eq!(value(&s, 0, 4), CellValue::Number(0.1));
    assert_eq!(
        value(&s, 12, 0),
        CellValue::text("=HYPERLINK(\"https://evil.example\")")
    );
    assert_eq!(formula(&s, 12, 0), "");
    let sheet = &s.workbook().sheets[0];
    let style = s.workbook().style(sheet.get_cell(12, 0).unwrap().style_id);
    assert!(style.quote_prefix);
    // 15 June 2026.
    assert_eq!(value(&s, 14, 0), CellValue::Number(46_188.));
    assert_eq!(value(&s, 15, 0), CellValue::Number(84.));
}

#[test]
fn inputs_in_results_of_a_formula_are_the_same_as_one_by_one() {
    let new = || {
        let mut s = book();
        put(&mut s, &[(0, 2, "=SEQUENCE(4)"), (0, 4, "=SUM(C1:C4)")]);
        s
    };
    same_as_one_by_one(new, &[at(2, 2, "50"), at(0, 0, "1")]);
    same_as_one_by_one(new, &[at(0, 2, "=SEQUENCE(2)"), at(3, 2, "5")]);
}

#[test]
fn a_table_grows_with_each_new_row() {
    let inputs = [
        at(3, 0, "3"),
        at(3, 1, "30"),
        at(4, 0, "4"),
        at(4, 1, "40"),
        at(6, 0, "apart"),
    ];
    let s = same_as_one_by_one(with_table, &inputs);
    let table = &s.workbook().sheets[0].tables[0];
    assert_eq!(table.range, MergedRange::clamped(0, 0, 4, 1));
    // Read like the shares above it.
    assert_eq!(value(&s, 4, 1), CellValue::Number(0.4));
}

/// The cell below a share is one too, also if a result of a formula was there until now.
#[test]
fn a_share_below_a_table_is_read_like_the_ones_above_it() {
    let new = || {
        let mut s = book();
        put(&mut s, &[(0, 1, "Share"), (1, 1, "5%"), (2, 1, "20%")]);
        s.create_table(0, 0, 1, 2, 1, TableCreateOptions::default())
            .unwrap();
        put(&mut s, &[(3, 0, "=SEQUENCE(1,2)")]);
        assert_eq!(value(&s, 3, 1), CellValue::Number(2.));
        s
    };
    let s = same_as_one_by_one(new, &[at(3, 0, ""), at(3, 1, "10")]);
    assert_eq!(value(&s, 3, 1), CellValue::Number(0.1));
    let s = same_as_one_by_one(new, &[at(3, 1, "10")]);
    assert_eq!(value(&s, 3, 1), CellValue::Number(0.1));
    // The table grows here too, so the number has to fit its format.
    let mut s = new();
    s.set_cell_inputs_on(0, &[at(3, 1, "10")], day()).unwrap();
    assert_eq!(value(&s, 3, 1), CellValue::Number(0.1));
    assert_eq!(s.workbook().sheets[0].tables[0].range.end_row, 3);
}

#[test]
fn a_table_that_grows_leaves_the_one_beside_it_alone() {
    let mut s = book();
    put(
        &mut s,
        &[
            (0, 3, "c"),
            (0, 4, "d"),
            (1, 4, "10%"),
            (2, 4, "20%"),
            (3, 3, "x"),
            (0, 0, "a"),
            (0, 1, "b"),
            (1, 1, "10%"),
            (2, 0, "1"),
            (2, 1, "20%"),
        ],
    );
    // The longer one comes first.
    let options = TableCreateOptions::default;
    s.create_table(0, 0, 3, 3, 4, options()).unwrap();
    s.create_table(0, 0, 0, 2, 1, options()).unwrap();
    assert!(s.workbook().sheets[0].get_cell(3, 4).is_none());
    s.set_cell_inputs_on(0, &[at(3, 0, "7")], day()).unwrap();
    let sheet = &s.workbook().sheets[0];
    assert_eq!(sheet.tables[1].range.end_row, 3);
    assert!(sheet.get_cell(3, 4).is_none());
    let style = sheet.get_cell(3, 1).unwrap().style_id;
    assert_eq!(s.workbook().format_code_for(style), Some("0%"));
}

/// A table in A1:B3 with a share in B3, next to one that is longer and comes first. A4 may
/// change, and B4 is empty.
fn beside_a_longer_one(is_locked: bool) -> EditSession {
    let mut s = book();
    put(
        &mut s,
        &[
            (0, 3, "c"),
            (0, 4, "d"),
            (3, 3, "x"),
            (0, 0, "a"),
            (0, 1, "b"),
            (2, 0, "1"),
            (2, 1, "20%"),
        ],
    );
    let options = TableCreateOptions::default;
    s.create_table(0, 0, 3, 3, 4, options()).unwrap();
    s.create_table(0, 0, 0, 2, 1, options()).unwrap();
    let unlocked = StylePatch {
        unlocked: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 3, 0, 3, 0, &unlocked).unwrap();
    let mut wb = s.workbook().clone();
    assert!(wb.sheets[0].get_cell(3, 1).is_none());
    wb.sheets[0].protected = is_locked;
    EditSession::from_workbook(wb)
}

#[test]
fn no_way_to_fill_a_cell_changes_a_locked_one_beside_it() {
    type Fill = fn(&mut EditSession);
    let ways: [Fill; 3] = [
        |s| drop(s.set_cell_input_on(0, 3, 0, "7", day()).unwrap()),
        |s| drop(s.set_cell_inputs_on(0, &[at(3, 0, "7")], day()).unwrap()),
        |s| {
            let clip = Clip::from_text("7").unwrap();
            let area = MergedRange::clamped(3, 0, 3, 0);
            s.paste(0, area, &clip, PasteMode::All).unwrap();
        },
    ];
    for (i, fill) in ways.into_iter().enumerate() {
        for is_locked in [true, false] {
            let mut s = beside_a_longer_one(is_locked);
            fill(&mut s);
            assert_eq!(value(&s, 3, 0), CellValue::Number(7.), "{i}");
            let sheet = &s.workbook().sheets[0];
            let ends: Vec<_> = sheet.tables.iter().map(|t| t.range.end_row).collect();
            assert_eq!(ends, [3, if is_locked { 2 } else { 3 }], "{i}");
            assert_eq!(sheet.get_cell(3, 1).is_none(), is_locked, "{i}");
            assert!(sheet.get_cell(3, 4).is_none(), "{i}");
            assert!(s.undo() && !s.can_undo(), "{i}");
        }
    }
}

#[test]
fn a_table_does_not_grow_over_locked_cells() {
    let locked = |last_col: u32| {
        let mut s = with_table();
        let unlocked = StylePatch {
            unlocked: Some(true),
            ..Default::default()
        };
        s.set_range_style(0, 3, 0, 4, last_col, &unlocked).unwrap();
        let mut wb = s.workbook().clone();
        wb.sheets[0].protected = true;
        EditSession::from_workbook(wb)
    };
    for (last_col, end) in [(0, 2), (1, 4)] {
        let mut s = locked(last_col);
        s.set_cell_inputs_on(0, &[at(3, 0, "3"), at(4, 0, "4")], day())
            .unwrap();
        assert_eq!(value(&s, 4, 0), CellValue::Number(4.));
        let sheet = &s.workbook().sheets[0];
        assert_eq!(sheet.tables[0].range.end_row, end);
        assert_eq!(sheet.get_cell(3, 1).is_some(), last_col == 1);
    }
}

#[test]
fn results_that_are_not_taken_back_cannot_be_typed_over_in_part() {
    let mut s = book();
    put(&mut s, &[(0, 2, "=SEQUENCE(3)")]);
    // As a file has it that is only calculated on request.
    let mut wb = s.workbook().clone();
    wb.calculation.mode = jadawel_core::calculation::Mode::Manual;
    let mut s = EditSession::from_workbook(wb);
    for input in [at(1, 2, "50"), at(0, 2, "50"), at(2, 2, "")] {
        refused(&mut s, &[at(9, 9, "1"), input], INPUT_SPILL_MESSAGE);
    }
    let before = s.snapshot();
    let clip = Clip::from_text("50").unwrap();
    let area = MergedRange::clamped(1, 2, 1, 2);
    let errors = [
        s.set_cell_input_on(0, 1, 2, "50", day()).map(drop),
        s.paste(0, area, &clip, PasteMode::Values).map(drop),
    ];
    for error in errors.map(Result::unwrap_err) {
        assert!(error.to_string().contains(INPUT_SPILL_MESSAGE), "{error}");
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot()) && !s.can_undo());
    // The formula itself can change.
    s.set_cell_input_on(0, 0, 2, "=SEQUENCE(2)", day()).unwrap();
    assert!(s.undo());
    let all = [at(0, 2, "7"), at(1, 2, "8"), at(2, 2, "9")];
    s.set_cell_inputs_on(0, &all, day()).unwrap();
    s.recalculate_with_date(Some(day())).unwrap();
    for (row, number) in [(0, 7.), (1, 8.), (2, 9.)] {
        assert_eq!(value(&s, row, 2), CellValue::Number(number));
    }
}

#[test]
fn a_paste_of_what_a_result_shows_now_is_still_a_paste() {
    let mut s = book();
    put(&mut s, &[(1, 0, "1"), (0, 2, "=SEQUENCE(3,1,A2)")]);
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 1, 0, 1, 2, &bold).unwrap();
    let mut wb = s.workbook().clone();
    wb.calculation.mode = jadawel_core::calculation::Mode::Manual;
    let mut s = EditSession::from_workbook(wb);
    let row = MergedRange::clamped(1, 0, 1, 2);
    let clip = Clip::from_text("10\t50\t2").unwrap();
    let before = s.snapshot();
    assert_eq!(value(&s, 1, 2), CellValue::Number(2.));
    for mode in [PasteMode::Values, PasteMode::All, PasteMode::Formulas] {
        let error = s.paste(0, row, &clip, mode).unwrap_err().to_string();
        assert!(error.contains(INPUT_SPILL_MESSAGE), "{mode:?}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot()) && !s.can_undo());
    }
    // A format alone writes nothing in it, and a blank that is skipped does not either.
    let copied = Clip::copy(s.workbook(), &s.workbook().sheets[0], row);
    s.paste(0, row, &copied, PasteMode::Formats).unwrap();
    assert_eq!(value(&s, 1, 2), CellValue::Number(2.));
    let clip = Clip::from_text("10\t50\t").unwrap();
    let options = PasteOptions {
        mode: PasteMode::Values,
        skip_blanks: true,
        ..Default::default()
    };
    s.paste_special(0, row, &clip, options).unwrap();
    s.recalculate_with_date(Some(day())).unwrap();
    for (col, number) in [(0, 10.), (1, 50.), (2, 11.)] {
        assert_eq!(value(&s, 1, col), CellValue::Number(number));
    }
}

#[test]
fn a_swap_of_names_keeps_references_to_a_strange_one() {
    let mut s = book();
    let strange = "\u{E000}0";
    put(
        &mut s,
        &[
            (0, 0, "a"),
            (0, 1, "b"),
            (0, 2, strange),
            (1, 0, "1"),
            (1, 1, "2"),
            (1, 2, "3"),
        ],
    );
    let options = TableCreateOptions {
        name: Some("Sales".into()),
        ..Default::default()
    };
    s.create_table(0, 0, 0, 1, 2, options).unwrap();
    let to_strange = format!("SUM(Sales[{strange}])");
    put(&mut s, &[(0, 6, &format!("={to_strange}"))]);
    put(&mut s, &[(1, 6, "=SUM(Sales[a])")]);
    s.set_cell_inputs_on(0, &[at(0, 0, "b"), at(0, 1, "a")], day())
        .unwrap();
    assert_eq!(formula(&s, 0, 6), to_strange);
    assert_eq!(formula(&s, 1, 6), "SUM(Sales[b])");
    assert_eq!(value(&s, 0, 2), CellValue::text(strange));
}

#[test]
fn rows_that_a_filter_hides_get_what_was_meant_for_them() {
    let mut s = book();
    put(
        &mut s,
        &[(0, 0, "Key"), (1, 0, "x"), (2, 0, "y"), (3, 0, "x")],
    );
    let range = MergedRange::clamped(0, 0, 3, 1);
    s.filter_values(0, range, 0, BTreeSet::from(["x".into()]))
        .unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    s.set_cell_inputs_on(0, &[at(1, 1, "1"), at(2, 1, "2"), at(3, 1, "3")], day())
        .unwrap();
    for row in 1..4 {
        assert_eq!(value(&s, row, 1), CellValue::Number(f64::from(row)));
    }
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    assert!(s.undo());
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    assert_eq!(value(&s, 2, 1), CellValue::Empty);
}

#[test]
fn columns_of_a_table_get_exactly_the_names_that_are_typed() {
    let mut s = with_table();
    put(&mut s, &[(0, 6, "=SUM(Sales[a])")]);
    // They swap names, and a new formula knows them already.
    let swap = [at(0, 0, "b"), at(0, 1, "a"), at(1, 6, "=SUM(Sales[a])")];
    s.set_cell_inputs_on(0, &swap, day()).unwrap();
    assert_eq!(formula(&s, 0, 6), "SUM(Sales[b])");
    assert_eq!(value(&s, 0, 6), CellValue::Number(3.));
    let CellValue::Number(shares) = value(&s, 1, 6) else {
        panic!("no sum")
    };
    assert!((shares - 0.3).abs() < 1e-9);
    assert!(s.undo());
    assert_eq!(formula(&s, 0, 6), "SUM(Sales[a])");
    assert_eq!(value(&s, 0, 0), CellValue::text("a"));
    assert!(s.redo() && s.undo());

    // A number or a formula is only a text there.
    s.set_cell_inputs_on(0, &[at(0, 0, "2024"), at(0, 1, "'=x")], day())
        .unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::text("2024"));
    assert_eq!(value(&s, 0, 1), CellValue::text("=x"));
    let table = &s.workbook().sheets[0].tables[0];
    let names: Vec<&str> = table.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["2024", "=x"]);
    assert!(s.undo());

    // Nobody gets another name than the one that was typed.
    for (first, second) in [("same", "SAME"), ("", "c"), ("'", "c"), ("c", " ")] {
        let inputs = [at(5, 5, "1"), at(0, 0, first), at(0, 1, second)];
        refused(&mut s, &inputs, INPUT_HEADER_MESSAGE);
    }
    refused(&mut s, &[at(0, 0, "B")], INPUT_HEADER_MESSAGE);
    assert!(s.redo());
    assert_eq!(value(&s, 0, 0), CellValue::text("2024"));
}

#[test]
fn locked_cells_refuse_all_of_the_inputs() {
    let mut s = book();
    let unlocked = StylePatch {
        unlocked: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 1, 0, &unlocked).unwrap();
    let mut wb = s.workbook().clone();
    wb.sheets[0].protected = true;
    let mut s = EditSession::from_workbook(wb);
    refused(&mut s, &[at(0, 0, "1"), at(0, 1, "2")], "locked");
    s.set_cell_inputs_on(0, &[at(0, 0, "1"), at(1, 0, "2")], day())
        .unwrap();
    assert_eq!(value(&s, 1, 0), CellValue::Number(2.));
}

#[test]
fn merged_cells_and_arrays_are_not_torn_and_new_reports_are_ordinary_cells() {
    let mut s = book();
    s.merge_cells(0, 0, 0, 1, 1).unwrap();
    for raw in ["2", ""] {
        refused(&mut s, &[at(0, 0, "1"), at(1, 1, raw)], PASTE_MERGE_MESSAGE);
    }
    s.set_cell_inputs_on(0, &[at(0, 0, "1"), at(2, 0, "2")], day())
        .unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::Number(1.));

    let mut wb = book().workbook().clone();
    let array = Cell {
        formula: Some("C1:C3*2".into()),
        array_range: Some(MergedRange::clamped(0, 0, 2, 0)),
        ..Default::default()
    };
    wb.sheets[0].set_cell(0, 0, array);
    let mut s = EditSession::from_workbook(wb);
    let all = [at(2, 0, "3"), at(0, 0, "1"), at(1, 0, "")];
    refused(&mut s, &all[..1], "part of an array");
    refused(&mut s, &all[..2], "part of an array");
    s.set_cell_inputs_on(0, &all, day()).unwrap();
    assert_eq!(value(&s, 0, 0), CellValue::Number(1.));
    assert_eq!(value(&s, 1, 0), CellValue::Empty);
    assert_eq!(formula(&s, 0, 0), "");

    let mut s = book();
    put(
        &mut s,
        &[
            (0, 0, "Region"),
            (0, 1, "Sales"),
            (1, 0, "East"),
            (1, 1, "30"),
            (2, 0, "West"),
            (2, 1, "10"),
        ],
    );
    let source = MergedRange::clamped(0, 0, 2, 1);
    let sheet = s
        .create_pivot(0, source, "rows=1 values=2:sum", false)
        .unwrap();
    // A new report is made of ordinary cells, for one input and for many. One that a file
    // brought along is in `keep.rs`.
    assert_eq!(
        s.workbook()
            .pivot_ranges(&s.workbook().sheets[sheet])
            .count(),
        0
    );
    s.set_cell_input_on(sheet, 2, 0, "1", day()).unwrap();
    s.set_cell_inputs_on(sheet, &[at(50, 50, "1"), at(2, 0, "2")], day())
        .unwrap();
    let cell = s.workbook().sheets[sheet].get_cell(2, 0).unwrap();
    assert_eq!(cell.value, CellValue::Number(2.));
}

#[test]
fn places_and_sizes_are_checked_before_anything_changes() {
    let mut s = book();
    put(&mut s, &[(0, 0, "1"), (0, 0, "2")]);
    assert!(s.undo());
    refused(
        &mut s,
        &[at(0, 0, "5"), at(3, 3, "6"), at(0, 0, "5")],
        INPUT_TWICE_MESSAGE,
    );
    refused(&mut s, &[at(0, 0, "5"), at(1_048_576, 0, "6")], "bounds");
    refused(&mut s, &[at(0, 0, "5"), at(0, 16_384, "6")], "bounds");
    let long = "x".repeat(32_768);
    refused(&mut s, &[at(0, 0, "5"), at(1, 0, &long)], "character limit");
    assert!(s.set_cell_inputs_on(9, &[at(0, 0, "5")], day()).is_err());
    // Nothing to type is no edit.
    let revision = s.revision();
    s.set_cell_inputs_on(0, &[], day()).unwrap();
    assert!(s.revision() == revision && s.can_redo());
    s.hold_edits(true);
    refused(&mut s, &[at(0, 0, "5")], "cannot be edited");
    s.hold_edits(false);
    assert!(s.redo());
    assert_eq!(value(&s, 0, 0), CellValue::Number(2.));

    let limits = SecurityLimits {
        max_materialized_cells: 3,
        ..SecurityLimits::default()
    };
    s.set_workbook_limits(&limits);
    let three = [at(1, 0, "1"), at(2, 0, "2"), at(3, 0, "3")];
    refused(&mut s, &three, "cell budget");
    s.set_cell_inputs_on(0, &three[..2], day()).unwrap();
}
