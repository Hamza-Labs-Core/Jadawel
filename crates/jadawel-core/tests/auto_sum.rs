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

fn sales() -> TableSetup {
    TableSetup {
        name: "Sales".into(),
        header_row: true,
        total_row: false,
        banded_rows: true,
        banded_columns: false,
        first_column: false,
        last_column: false,
        style: None,
        total_label: "Total".into(),
    }
}

#[test]
fn a_table_gets_a_total_row() {
    let mut s = block();
    let id = s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
    for area in ["C5", "B2:C4"] {
        let found = auto_sum(s.workbook(), 0, at(area)).unwrap();
        let columns = if area == "C5" { vec![2] } else { vec![1, 2] };
        assert_eq!(found, AutoSum::TableTotal { table: id, columns }, "{area}");
    }
    s.add_total_row(0, id, &[2], "المجموع").unwrap();
    assert_eq!(
        (shown(&s, "A5"), shown(&s, "C5")),
        ("المجموع".into(), "60".into())
    );
}

#[test]
fn the_selected_columns_of_a_table_get_the_sum() {
    let mut s = session(&[
        ("A1", "Name"),
        ("B1", "Amount"),
        ("C1", "Note"),
        ("A2", "Mona"),
        ("B2", "5"),
        ("C2", "a"),
        ("A3", "Omar"),
        ("B3", "7"),
        ("C3", "b"),
    ]);
    let id = s.format_as_table(0, at("A1:C3"), &sales()).unwrap();
    let found = auto_sum(s.workbook(), 0, at("B4")).unwrap();
    let AutoSum::TableTotal { table, columns } = found else {
        panic!("no table");
    };
    assert_eq!((table, &columns[..]), (id, &[1][..]));
    s.add_total_row(0, table, &columns, "Total").unwrap();
    let row = ["A4", "B4", "C4"].map(|cell| shown(&s, cell));
    assert_eq!(row, ["Total", "12", ""]);
    assert!(s.undo());
    assert_eq!(shown(&s, "B4"), "");
    // Under a column of texts it is as if the row was turned on.
    let found = auto_sum(s.workbook(), 0, at("A4")).unwrap();
    let columns = Vec::new();
    assert_eq!(found, AutoSum::TableTotal { table: id, columns });
}

#[test]
fn no_table_takes_a_total_for_its_data() {
    let mut s = block();
    s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
    put(&mut s, "H1", "=SUM(Sales[Jan])");
    let message = fill(&mut s, "B2:D5").unwrap_err();
    assert_eq!(
        message,
        malformed(jadawel_core::edit::PARTLY_TABLE_MESSAGE.into())
    );
    assert_eq!(shown(&s, "H1"), "6");
    // Beside the table there can be totals.
    fill(&mut s, "B2:D4").unwrap();
    assert_eq!(formula(&s, "D4"), "SUM(B4:C4)");
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:C4"));

    // A formula in a cell that had something already.
    let mut s = block();
    put(&mut s, "C5", "note");
    s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
    s.set_total_input(0, 4, 2, "=SUM(C2:C4)").unwrap();
    assert_eq!(shown(&s, "C5"), "60");
    assert_eq!(s.workbook().sheets[0].tables[0].range, at("A1:C4"));
}

#[test]
fn dates_are_not_added_up() {
    let mut s = session(&[
        ("A2", "2026-01-05"),
        ("B2", "120"),
        ("A3", "2026-01-06"),
        ("B3", "30"),
    ]);
    fill(&mut s, "A2:C2").unwrap();
    assert_eq!(formula(&s, "C2"), "SUM(B2)");
    assert_eq!(shown(&s, "C2"), "120");
    fill(&mut s, "A2:B3").unwrap();
    assert_eq!(formula(&s, "A4"), "");
    assert_eq!(formula(&s, "B4"), "SUM(B2:B3)");

    // As the header of a column, also with only the month.
    let month = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("mmm".into())),
        ..Default::default()
    };
    for only_month in [false, true] {
        let mut s = session(&[("B1", "2026-01-01"), ("B2", "1"), ("B3", "2")]);
        if only_month {
            s.set_range_style(0, 0, 1, 0, 1, &month).unwrap();
        }
        assert_eq!(offered(&s, "B4"), "SUM(B2:B3");
        fill(&mut s, "B1:B3").unwrap();
        assert_eq!(formula(&s, "B4"), "SUM(B2:B3)");
    }

    let mut s = session(&[("B1", "1"), ("B2", "2026-01-01"), ("B3", "2")]);
    let message = fill(&mut s, "B1:B3").unwrap_err();
    assert_eq!(message, malformed(jadawel_core::edit::DATES_MESSAGE.into()));
    assert_eq!(formula(&s, "B4"), "");
}

#[test]
fn no_number_is_added_up_twice() {
    for area in ["D2:E4", "D2:F4"] {
        let mut s = block();
        fill(&mut s, area).unwrap();
        assert_eq!(shown(&s, "D2"), "11");
        assert_eq!(shown(&s, "D4"), "33");
        assert_eq!(formula(&s, "E2"), "");
    }
    let mut s = block();
    fill(&mut s, "D2:E2").unwrap();
    assert_eq!((shown(&s, "D2"), shown(&s, "E2")), ("11".into(), "".into()));
    // Several empty rows under the numbers get one row of totals.
    let mut s = block();
    fill(&mut s, "B5:C6").unwrap();
    assert_eq!(
        (shown(&s, "B5"), shown(&s, "C5")),
        ("6".into(), "60".into())
    );
    assert_eq!(formula(&s, "B6"), "");
}

#[test]
fn rows_that_a_filter_hides_get_no_total() {
    let mut s = block();
    filter(&mut s, "A1:C4", 0, &["Mona", "Sara"]);
    fill(&mut s, "B2:D5").unwrap();
    assert_eq!(formula(&s, "D2"), "SUM(B2:C2)");
    assert_eq!(formula(&s, "D3"), "");
    assert_eq!(formula(&s, "D5"), "SUBTOTAL(9,D2:D4)");
    assert_eq!(shown(&s, "D5"), "44");
}

#[test]
fn many_totals_are_one_step() {
    let mut s = session(&[]);
    s.set_cell_input(0, 0, 0, "1").unwrap();
    s.set_cell_input(0, 0, 1, "2").unwrap();
    s.fill_range(0, 0, 0, 599, 1, jadawel_core::FillDirection::Down)
        .unwrap();
    fill(&mut s, "A1:C600").unwrap();
    assert_eq!(
        (shown(&s, "C1"), shown(&s, "C600")),
        ("3".into(), "3".into())
    );
    assert!(s.undo());
    assert_eq!(formula(&s, "C1"), "");
}

#[test]
fn the_format_for_text_is_not_taken() {
    let mut s = block();
    let text = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("@".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, 1, 3, 2, &text).unwrap();
    s.set_total_input(0, 4, 1, "=SUM(B2:B4)").unwrap();
    assert_eq!(value(&s, "B5"), jadawel_core::CellValue::Number(6.));
    fill(&mut s, "C2:C4").unwrap();
    assert_eq!(value(&s, "C5"), jadawel_core::CellValue::Number(60.));
    // The total of the totals has the format too.
    let mut s = block();
    let money = jadawel_core::StylePatch {
        num_fmt_code: Some(Some("#,##0.00".into())),
        ..Default::default()
    };
    s.set_range_style(0, 1, 1, 3, 2, &money).unwrap();
    fill(&mut s, "B2:D5").unwrap();
    assert_eq!(shown(&s, "D5"), "66.00");
}

/// Add the total row that is offered for these cells.
fn total_row(s: &mut EditSession, area: &str) {
    match auto_sum(s.workbook(), 0, at(area)).unwrap() {
        AutoSum::TableTotal { table, columns } => {
            s.add_total_row(0, table, &columns, "Total").unwrap();
        }
        other => panic!("{area}: {other:?}"),
    }
}

#[test]
fn an_empty_row_of_a_table_gets_no_total() {
    let table = |cells: &[(&str, &str)]| {
        let mut s = session(cells);
        s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
        put(&mut s, "H1", "=SUM(Sales[Amount])");
        assert_eq!(shown(&s, "H1"), "12");
        s
    };
    let cells = [
        ("A1", "Name"),
        ("B1", "Amount"),
        ("C1", "Pieces"),
        ("A2", "Mona"),
        ("B2", "5"),
        ("C2", "1"),
        ("A3", "Omar"),
        ("B3", "7"),
        ("C3", "2"),
        ("A4", "Sara"),
    ];
    for area in ["B2:B4", "B4:C4", "B2:C4"] {
        let mut s = table(&cells);
        total_row(&mut s, area);
        let texts = ["B4", "B5", "H1"].map(|cell| shown(&s, cell));
        assert_eq!(texts, ["", "12", "12"], "{area}");
    }
    // One cell in there: only numbers beside it are offered.
    assert_eq!(offered(&table(&cells), "B4"), "SUM(");

    // Between the rows there is no place for a total.
    let mut between = cells.to_vec();
    between.retain(|(cell, _)| !["B3", "C3"].contains(cell));
    between.push(("B4", "7"));
    let mut s = table(&between);
    let message = fill(&mut s, "B3:C3").unwrap_err();
    assert_eq!(
        message,
        malformed(jadawel_core::edit::IN_TABLE_MESSAGE.into())
    );
    assert_eq!((shown(&s, "B3"), shown(&s, "H1")), ("".into(), "12".into()));
}

#[test]
fn a_total_row_is_the_sum_that_was_asked_for() {
    let mut s = block();
    let id = s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
    total_row(&mut s, "C5");
    put(&mut s, "C5", "=SUBTOTAL(101,Sales[Feb])");
    assert_eq!(shown(&s, "C5"), "20");
    s.change_table(0, id, &sales()).unwrap();
    assert_eq!(shown(&s, "C5"), "");
    total_row(&mut s, "C5");
    assert_eq!(shown(&s, "C5"), "60");

    // The total row takes the whole column, so a date in it is refused.
    let mut s = session(&[
        ("A1", "Amount"),
        ("A2", "5"),
        ("A3", "2026-01-05"),
        ("A4", "7"),
    ]);
    s.format_as_table(0, at("A1:A4"), &sales()).unwrap();
    for area in ["A5", "A4:A5"] {
        let message = auto_sum(s.workbook(), 0, at(area)).unwrap_err();
        assert_eq!(
            message.to_string(),
            malformed(jadawel_core::edit::DATES_MESSAGE.into()),
            "{area}"
        );
    }
}

#[test]
fn totals_of_rows_stay_out_of_a_column_of_numbers() {
    let mut s = session(&[
        ("A1", "ID"),
        ("B1", "Amount"),
        ("C1", "Pieces"),
        ("A2", "1"),
        ("B2", "5"),
        ("C2", "1"),
        ("A3", "2"),
        ("B3", "7"),
        ("C3", "2"),
        ("A4", "3"),
        ("A5", "4"),
    ]);
    s.format_as_table(0, at("A1:C5"), &sales()).unwrap();
    put(&mut s, "H1", "=SUM(Sales[Amount])");
    let refused = malformed(jadawel_core::edit::IN_TABLE_MESSAGE.into());
    for area in ["B4:C5", "B4:B5"] {
        assert_eq!(fill(&mut s, area).unwrap_err(), refused, "{area}");
    }
    let texts = ["B4", "C4", "B5", "C5", "H1"].map(|cell| shown(&s, cell));
    assert_eq!(texts, ["", "", "", "", "12"]);

    // An empty column is for them.
    for area in ["C2:C4", "B2:C4"] {
        let mut s = session(&[
            ("A1", "Name"),
            ("B1", "Amount"),
            ("C1", "Sum"),
            ("A2", "Mona"),
            ("B2", "5"),
            ("A3", "Omar"),
            ("B3", "7"),
            ("A4", "Sara"),
            ("B4", "8"),
        ]);
        s.format_as_table(0, at("A1:C4"), &sales()).unwrap();
        put(&mut s, "H1", "=SUM(Sales[Amount])");
        fill(&mut s, area).unwrap();
        let texts = ["C2", "C3", "C4", "C5", "H1"].map(|cell| shown(&s, cell));
        assert_eq!(texts, ["5", "7", "8", "", "20"], "{area}");
    }
}

#[test]
fn a_table_at_the_end_of_the_sheet_gets_no_total_row() {
    let mut s = session(&[
        ("A1048574", "Name"),
        ("B1048574", "Amount"),
        ("A1048575", "Mona"),
        ("B1048575", "5"),
        ("A1048576", "Omar"),
    ]);
    let range = at("A1048574:B1048576");
    s.format_as_table(0, range, &sales()).unwrap();
    let found = auto_sum(s.workbook(), 0, at("B1048575:B1048576")).unwrap();
    let AutoSum::TableTotal { table, columns } = found else {
        panic!("{found:?}");
    };
    let error = s.add_total_row(0, table, &columns, "Total").unwrap_err();
    assert_eq!(
        error.to_string(),
        malformed(jadawel_core::edit::SHEET_END_MESSAGE.into())
    );
    assert_eq!(s.workbook().sheets[0].tables[0].range, range);
    assert_eq!(shown(&s, "B1048576"), "");
}

#[test]
fn new_rows_of_a_table_get_totals_like_the_others() {
    let mut s = session(&[
        ("A1", "Jan"),
        ("B1", "Feb"),
        ("C1", "Sum"),
        ("A2", "1"),
        ("B2", "10"),
        ("A3", "2"),
        ("B3", "20"),
        ("A4", "3"),
        ("B4", "30"),
        ("A5", "4"),
        ("B5", "40"),
    ]);
    s.format_as_table(0, at("A1:C5"), &sales()).unwrap();
    fill(&mut s, "C2:C3").unwrap();
    assert_eq!(formula(&s, "C3"), "SUM(A3:B3)");
    fill(&mut s, "C4:C5").unwrap();
    assert_eq!(formula(&s, "C5"), "SUM(A5:B5)");
    let texts = ["C2", "C3", "C4", "C5"].map(|cell| shown(&s, cell));
    assert_eq!(texts, ["11", "22", "33", "44"]);

    // A number that was typed is one of the data.
    assert!(s.undo());
    put(&mut s, "C3", "22");
    let refused = malformed(jadawel_core::edit::IN_TABLE_MESSAGE.into());
    assert_eq!(fill(&mut s, "C4:C5").unwrap_err(), refused);
    assert_eq!((shown(&s, "C4"), shown(&s, "C5")), ("".into(), "".into()));
}
