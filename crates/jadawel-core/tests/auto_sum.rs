// SPDX-License-Identifier: MPL-2.0
//! What AutoSum adds up.
use jadawel_core::edit::{auto_sum, AutoSum, TableSetup};
use jadawel_core::formula::reference_text;
use jadawel_core::typing::Region;
use jadawel_core::EditSession;

mod cells;
use cells::*;

/// The function and the cells that are offered for one cell.
fn offered(s: &EditSession, cell: &str) -> String {
    match auto_sum(s.workbook(), 0, at(cell)).unwrap() {
        AutoSum::Open { start, cells } => {
            format!("{start}{}", cells.map(reference_text).unwrap_or_default())
        }
        other => panic!("{other:?}"),
    }
}

/// Write the totals of a selection.
fn fill(s: &mut EditSession, area: &str) -> Result<(), String> {
    match auto_sum(s.workbook(), 0, at(area)).map_err(|e| e.to_string())? {
        AutoSum::Fill(totals) => s.write_totals(0, &totals).map_err(|e| e.to_string()),
        other => panic!("{other:?}"),
    }
}

fn block() -> EditSession {
    session(&[
        ("A1", "Name"),
        ("B1", "Jan"),
        ("C1", "Feb"),
        ("A2", "Mona"),
        ("B2", "1"),
        ("C2", "10"),
        ("A3", "Omar"),
        ("B3", "2"),
        ("C3", "20"),
        ("A4", "Sara"),
        ("B4", "3"),
        ("C4", "30"),
    ])
}

#[test]
fn the_numbers_above_come_first_and_then_those_beside() {
    let mut s = block();
    assert_eq!(offered(&s, "B5"), "SUM(B2:B4");
    assert_eq!(offered(&s, "D2"), "SUM(B2:C2");
    assert_eq!(offered(&s, "B7"), "SUM(B2:B6");
    assert_eq!(offered(&s, "F3"), "SUM(B3:E3");
    assert_eq!(offered(&s, "A5"), "SUM(");
    assert_eq!(offered(&s, "H20"), "SUM(");
    // An error in the list is not left out, and a date ends the list.
    put(&mut s, "B3", "=1/0");
    assert_eq!(offered(&s, "B5"), "SUM(B2:B4");
    put(&mut s, "B2", "2026-01-05");
    assert_eq!(offered(&s, "B5"), "SUM(B3:B4");
    // The first cell of all.
    assert_eq!(offered(&session(&[]), "A1"), "SUM(");
}

#[test]
fn earlier_totals_are_not_counted_twice() {
    let mut s = session(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "=SUM(A1:A2)"),
        ("A4", "4"),
        ("A5", "5"),
    ]);
    assert_eq!(offered(&s, "A6"), "SUM(A4:A5");
    put(&mut s, "A5", "=SUM(A4)");
    assert_eq!(offered(&s, "A6"), "SUM(A5");
    // Totals of rows are numbers like others.
    let s = session(&[
        ("A1", "1"),
        ("B1", "2"),
        ("C1", "=SUM(A1:B1)"),
        ("A2", "3"),
        ("B2", "4"),
        ("C2", "=SUM(A2:B2)"),
    ]);
    assert_eq!(offered(&s, "C3"), "SUM(C1:C2");
    assert_eq!(offered(&s, "D1"), "SUM(C1");
}

#[test]
fn a_filter_makes_it_a_subtotal() {
    let mut s = block();
    filter(&mut s, "A1:C4", 0, &["mona", "Mona", "Sara"]);
    assert_eq!(offered(&s, "B5"), "SUBTOTAL(9,B2:B4");
    fill(&mut s, "B2:C4").unwrap();
    assert_eq!(
        (shown(&s, "B5"), shown(&s, "C5")),
        ("4".into(), "40".into())
    );
    let mut s = block();
    s.set_region(Region {
        has_decimal_comma: Some(true),
        ..Region::default()
    });
    filter(&mut s, "A1:C4", 0, &["Mona", "Sara"]);
    assert_eq!(offered(&s, "B5"), "SUBTOTAL(9;B2:B4");
    fill(&mut s, "B2:C4").unwrap();
    assert_eq!(formula(&s, "B5"), "SUBTOTAL(9,B2:B4)");
}

#[test]
fn a_selection_gets_all_its_totals_in_one_step() {
    // Numbers only: the totals go below them.
    let mut s = block();
    fill(&mut s, "A1:C4").unwrap();
    assert_eq!(formula(&s, "A5"), "");
    assert_eq!(formula(&s, "B5"), "SUM(B1:B4)");
    assert_eq!(
        (shown(&s, "B5"), shown(&s, "C5")),
        ("6".into(), "60".into())
    );
    assert!(s.undo());
    assert_eq!(
        (shown(&s, "B5"), shown(&s, "C5")),
        (String::new(), String::new())
    );

    // With an empty row and column there is a total of everything.
    let mut s = block();
    fill(&mut s, "B2:D5").unwrap();
    assert_eq!(formula(&s, "D2"), "SUM(B2:C2)");
    assert_eq!(formula(&s, "D5"), "SUM(D2:D4)");
    assert_eq!(shown(&s, "D5"), "66");
    let message = fill(&mut s, "B2:D5").unwrap_err();
    assert_eq!(
        message,
        malformed(jadawel_core::edit::HAS_TOTALS_MESSAGE.into())
    );

    // One row, the empty cells below a list, and whole columns.
    let mut s = block();
    fill(&mut s, "B2:C2").unwrap();
    assert_eq!(formula(&s, "D2"), "SUM(B2:C2)");
    let mut s = block();
    fill(&mut s, "B5:C5").unwrap();
    assert_eq!(formula(&s, "C5"), "SUM(C2:C4)");
    let mut s = block();
    s.set_cell_input(0, 9, 0, "note").unwrap();
    let whole = jadawel_core::model::MergedRange::clamped(0, 1, u32::MAX, 2);
    let AutoSum::Fill(totals) = auto_sum(s.workbook(), 0, whole).unwrap() else {
        panic!();
    };
    s.write_totals(0, &totals).unwrap();
    assert_eq!(formula(&s, "B10"), "SUM(B1:B9)");
}

/// The text of an error from the core.
fn malformed(message: String) -> String {
    jadawel_core::JadawelError::MalformedContent(message).to_string()
}

#[test]
fn nothing_is_written_over() {
    let mut s = block();
    put(&mut s, "C5", "note");
    let before = saved(&s);
    let message = fill(&mut s, "B2:C4").unwrap_err();
    assert_eq!(
        message,
        malformed(jadawel_core::edit::TOTAL_SPACE_MESSAGE.into())
    );
    let message = fill(&mut s, "A1:A4").unwrap_err();
    assert_eq!(
        message,
        malformed(jadawel_core::edit::NO_NUMBERS_MESSAGE.into())
    );
    assert!(before == saved(&s));
}

#[test]
fn totals_look_like_the_numbers() {
    let mut s = block();
    let patch = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("#,##0.00".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, 1, 3, 1, &patch).unwrap();
    fill(&mut s, "B2:C4").unwrap();
    assert_eq!(
        (shown(&s, "B5"), shown(&s, "C5")),
        ("6.00".into(), "60".into())
    );

    // A single total is one step too, however it is written.
    for typed in [false, true] {
        let mut s = block();
        s.set_range_style(0, 1, 1, 3, 1, &patch).unwrap();
        if typed {
            s.set_total_input(0, 4, 1, "=SUM(B2:B4)").unwrap();
        } else {
            fill(&mut s, "B2:B4").unwrap();
        }
        assert_eq!(shown(&s, "B5"), "6.00");
        assert!(s.undo());
        assert_eq!(
            (shown(&s, "B5"), shown(&s, "B4")),
            ("".into(), "3.00".into())
        );
        put(&mut s, "B5", "7");
        assert_eq!(shown(&s, "B5"), "7");
    }

    // Whole columns are fine. Another function, or a format of its own, stays as it is.
    let mut s = block();
    s.set_range_style(0, 1, 1, 3, 1, &patch).unwrap();
    s.set_total_input(0, 0, 4, "=SUM(B:C)").unwrap();
    s.set_total_input(0, 1, 4, "=COUNT(B2:B4)").unwrap();
    let percent = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("0%".into())),
        ..Default::default()
    };
    s.set_range_style(0, 2, 4, 2, 4, &percent).unwrap();
    s.set_total_input(0, 2, 4, "=SUM(B2:B4)").unwrap();
    assert_eq!(
        (shown(&s, "E1"), shown(&s, "E2"), shown(&s, "E3")),
        ("66.00".into(), "3".into(), "600%".into())
    );
}

#[test]
fn a_table_gets_a_total_row() {
    let mut s = block();
    let setup = TableSetup {
        name: "Sales".into(),
        header_row: true,
        total_row: false,
        banded_rows: true,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: None,
        total_label: "Total".into(),
    };
    let id = s.format_as_table(0, at("A1:C4"), &setup).unwrap();
    for area in ["C5", "B2:C4"] {
        let found = auto_sum(s.workbook(), 0, at(area)).unwrap();
        assert_eq!(found, AutoSum::TableTotal(id), "{area}");
    }
    s.add_total_row(0, id, "المجموع").unwrap();
    assert_eq!(
        (shown(&s, "A5"), shown(&s, "C5")),
        ("المجموع".into(), "60".into())
    );
}
