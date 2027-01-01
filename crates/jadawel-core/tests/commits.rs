// SPDX-License-Identifier: MPL-2.0
//! What a host that shares a workbook learns about the edits of a session.
use jadawel_core::calculation::Mode;
use jadawel_core::edit::{Commit, HELD_MESSAGE};
use jadawel_core::model::MergedRange;
use jadawel_core::{CellValue, EditSession, JadawelError, StylePatch};

fn watched() -> EditSession {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 1, 0, "=A1*2").unwrap();
    s.watch_commits();
    assert_eq!(s.take_commit(), Commit::None);
    s
}

fn cells(places: &[(usize, u32, u32)]) -> Commit {
    Commit::Cells(places.to_vec())
}

#[test]
fn a_typed_value_is_told_once_without_the_results_that_follow_it() {
    let mut s = watched();
    s.set_cell_input(0, 0, 0, "5").unwrap();
    assert_eq!(
        s.workbook().sheets[0].get_cell(1, 0).unwrap().value,
        CellValue::Number(10.)
    );
    assert_eq!(s.take_commit(), cells(&[(0, 0, 0)]));
    assert_eq!(s.take_commit(), Commit::None);
}

#[test]
fn a_failed_edit_is_no_commit() {
    let mut s = watched();
    assert!(s.set_cell_input(0, 0, 0, &"x".repeat(40_000)).is_err());
    assert!(s.set_cell_input(7, 0, 0, "5").is_err());
    let result = s.for_each(&[0u32, 1], |s, row| {
        if row == 1 {
            return Err(JadawelError::MalformedContent("no".into()));
        }
        s.set_cell_input(0, row, 3, "5").map(drop)
    });
    assert!(result.is_err());
    assert_eq!(s.take_commit(), Commit::None);
    // What failed before says nothing about the next edit.
    s.set_cell_input(0, 4, 0, "after").unwrap();
    assert_eq!(s.take_commit(), cells(&[(0, 4, 0)]));
}

#[test]
fn undo_and_redo_are_commits_of_their_own() {
    let mut s = watched();
    s.set_cell_input(0, 0, 0, "5").unwrap();
    assert_eq!(s.take_commit(), cells(&[(0, 0, 0)]));
    assert!(s.undo());
    assert_eq!(s.take_commit(), cells(&[(0, 0, 0)]));
    assert!(s.redo());
    assert_eq!(s.take_commit(), cells(&[(0, 0, 0)]));
    // Both between two looks leave nothing to tell.
    assert!(s.undo());
    assert!(s.redo());
    assert_eq!(s.take_commit(), Commit::None);
}

#[test]
fn changes_that_are_not_values_of_cells_are_told_as_such() {
    let area = MergedRange::clamped(0, 0, 0, 1);
    type Edit = fn(&mut EditSession, MergedRange);
    let edits: [(&str, Edit); 6] = [
        ("insert", |s, _| {
            s.insert_rows(0, 0, 1).unwrap();
        }),
        ("shift", |s, area| {
            s.shift_cells(0, area, true, false).unwrap();
        }),
        ("merge", |s, area| {
            s.merge_cells(
                0,
                area.start_row,
                area.start_col,
                area.end_row,
                area.end_col,
            )
            .unwrap();
        }),
        ("bold", |s, _| {
            let bold = StylePatch {
                bold: Some(true),
                ..Default::default()
            };
            s.set_range_style(0, 0, 0, 0, 0, &bold).unwrap();
        }),
        // The value gets the format of a date.
        ("date", |s, _| {
            s.set_cell_input(0, 0, 0, "2024-03-05").unwrap();
        }),
        ("rename", |s, _| {
            s.rename_sheet(0, "Other").unwrap();
        }),
    ];
    for (name, edit) in edits {
        let mut s = watched();
        edit(&mut s, area);
        assert_eq!(s.take_commit(), Commit::Other, "{name}");
        assert_eq!(s.take_commit(), Commit::None, "{name}");
        // Undo of it is no change of values either.
        assert!(s.undo(), "{name}");
        assert_eq!(s.take_commit(), Commit::Other, "{name}");
    }
}

#[test]
fn a_structural_edit_stays_visible_behind_a_value() {
    let mut s = watched();
    s.insert_rows(0, 9, 1).unwrap();
    s.set_cell_input(0, 0, 0, "5").unwrap();
    assert_eq!(s.take_commit(), Commit::Other);
}

#[test]
fn a_formula_that_fills_cells_is_told_without_its_results() {
    let mut s = watched();
    s.set_cell_input(0, 0, 4, "=SEQUENCE(3)").unwrap();
    assert!(s.workbook().sheets[0].get_cell(2, 4).is_some());
    assert_eq!(s.take_commit(), cells(&[(0, 0, 4)]));
}

#[test]
fn held_edits_change_nothing_but_the_workbook_can_be_saved() {
    let mut s = watched();
    s.set_cell_input(0, 0, 0, "5").unwrap();
    let revision = s.revision();
    s.hold_edits(true);
    let refused = s.set_cell_input(0, 0, 0, "6").unwrap_err();
    assert!(matches!(refused, JadawelError::SecurityLimit(m) if m == HELD_MESSAGE));
    assert!(!s.undo() && !s.redo());
    assert!(s.ensure_complete().is_ok());
    assert_eq!(s.revision(), revision);
    s.hold_edits(false);
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert!(s.undo() && s.undo());
}

#[test]
fn calculations_leave_a_held_workbook_alone() {
    let mut s = watched();
    let mut manual = s.workbook().calculation;
    manual.mode = Mode::Manual;
    s.set_calculation(manual).unwrap();
    s.set_cell_input(0, 0, 0, "5").unwrap();
    s.set_cell_input(0, 0, 0, "6").unwrap();
    assert!(s.undo() && s.can_redo());
    s.take_commit();
    // The formula waits for a calculation, so one would show.
    let state = |s: &EditSession| {
        let wb = s.workbook();
        let result = wb.sheets[0].get_cell(1, 0).unwrap().value.clone();
        let history = (s.can_undo(), s.can_redo(), s.is_dirty());
        (s.revision(), history, wb.needs_calculation, result)
    };
    let before = state(&s);
    assert_eq!(before.3, CellValue::Number(2.));

    s.hold_edits(true);
    type Calculate = fn(&mut EditSession) -> Result<(), JadawelError>;
    let calculations: [(&str, Calculate); 3] = [
        ("sheet", |s| s.calculate_sheet(0)),
        ("book", |s| s.recalculate_with_date(None).map(drop)),
        ("in place", |s| {
            s.recalculate_in_place_with_date(None).map(drop)
        }),
    ];
    for (name, calculate) in calculations {
        let refused = calculate(&mut s).unwrap_err();
        assert!(
            matches!(refused, JadawelError::SecurityLimit(m) if m == HELD_MESSAGE),
            "{name}"
        );
        assert_eq!(state(&s), before, "{name}");
        assert_eq!(s.take_commit(), Commit::None, "{name}");
    }

    s.hold_edits(false);
    s.calculate_sheet(0).unwrap();
    assert_eq!(state(&s).3, CellValue::Number(10.));
}

#[test]
fn an_adopted_workbook_is_no_commit_and_ends_the_history() {
    let mut s = watched();
    s.mark_saved();
    let mut other = EditSession::new_blank(false);
    other.set_cell_input(0, 0, 0, "from a peer").unwrap();
    let before = s.revision();
    s.adopt(other.workbook().clone());
    assert_ne!(s.revision(), before);
    assert_eq!(s.take_commit(), Commit::None);
    assert!(!s.can_undo() && !s.can_redo() && !s.is_dirty());
    s.set_cell_input(0, 2, 0, "mine").unwrap();
    assert_eq!(s.take_commit(), cells(&[(0, 2, 0)]));
    assert!(s.undo() && !s.undo());
    let value = &s.workbook().sheets[0].get_cell(0, 0).unwrap().value;
    assert_eq!(*value, CellValue::text("from a peer"));
}

#[test]
fn nobody_goes_back_behind_a_new_start() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "private").unwrap();
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 1, 0, "private too").unwrap();
    assert!(s.undo() && s.can_redo() && s.is_dirty());
    s.start_over();
    s.watch_commits();
    assert!(!s.can_undo() && !s.can_redo() && !s.is_dirty());
    assert!(!s.undo() && !s.redo());
    assert_eq!(s.take_commit(), Commit::None);
    s.set_cell_input(0, 0, 0, "2").unwrap();
    assert!(s.undo() && !s.undo());
    assert!(!s.is_dirty());
    let value = &s.workbook().sheets[0].get_cell(0, 0).unwrap().value;
    assert_eq!(*value, CellValue::Number(1.));
}

#[test]
fn a_session_that_nobody_watches_cannot_tell() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    assert_eq!(s.take_commit(), Commit::Other);
}
