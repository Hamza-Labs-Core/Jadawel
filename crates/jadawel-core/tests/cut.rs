// SPDX-License-Identifier: MPL-2.0
//! Cutting and pasting: the cells move, and what refers to them follows.
use jadawel_core::{
    calculation::Mode,
    edit::{
        INPUT_SPILL_MESSAGE, MOVE_FILTER_MESSAGE, MOVE_HEADER_MESSAGE, MOVE_RESULTS_MESSAGE,
        MOVE_SPACE_MESSAGE, PASTE_MERGE_MESSAGE,
    },
    formula::shown_formula,
    model::{ChartKind, MergedRange, Workbook},
    parse_bytes,
    table::TableCreateOptions,
    write_xlsx, EditSession, SecurityLimits, StylePatch,
};

/// `B2` or `B2:D5`.
fn at(range: &str) -> MergedRange {
    let cell = |text: &str| {
        let digits = text.find(|c: char| c.is_ascii_digit()).unwrap();
        let col = text[..digits]
            .bytes()
            .fold(0, |n, b| n * 26 + u32::from(b - b'A') + 1);
        (text[digits..].parse::<u32>().unwrap() - 1, col - 1)
    };
    let (a, b) = range.split_once(':').unwrap_or((range, range));
    let ((r1, c1), (r2, c2)) = (cell(a), cell(b));
    MergedRange::clamped(r1, c1, r2, c2)
}

fn session(cells: &[(&str, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (cell, input) in cells {
        put(&mut s, 0, cell, input);
    }
    s
}

fn put(s: &mut EditSession, sheet: usize, cell: &str, input: &str) {
    let c = at(cell);
    s.set_cell_input(sheet, c.start_row, c.start_col, input)
        .unwrap();
}

fn cut(s: &mut EditSession, from: &str, to: &str) {
    let to = at(to);
    s.move_range(0, at(from), 0, (to.start_row, to.start_col))
        .unwrap();
}

fn formula(s: &EditSession, sheet: usize, cell: &str) -> String {
    let c = at(cell);
    s.workbook().sheets[sheet]
        .get_cell(c.start_row, c.start_col)
        .and_then(|cell| cell.formula.as_deref())
        .unwrap_or_default()
        .to_owned()
}

fn shown(s: &EditSession, sheet: usize, cell: &str) -> String {
    let c = at(cell);
    let wb = s.workbook();
    wb.sheets[sheet].formatted_cell_text(c.start_row, c.start_col, wb)
}

fn saved(s: &EditSession) -> Vec<u8> {
    write_xlsx(s.workbook()).unwrap()
}

fn reopened(wb: &Workbook) -> Workbook {
    let bytes = write_xlsx(wb).unwrap();
    parse_bytes(&bytes, Some("again.xlsx"), &SecurityLimits::default()).unwrap()
}

fn refused(s: &mut EditSession, from: &str, to: &str, message: &str) {
    let before = saved(s);
    let (dirty, revision) = (s.is_dirty(), s.revision());
    let place = at(to);
    let error = s
        .move_range(0, at(from), 0, (place.start_row, place.start_col))
        .unwrap_err();
    assert!(error.to_string().contains(message), "{from} {to}: {error}");
    assert!(before == saved(s), "a refused move changed something");
    assert_eq!((dirty, revision), (s.is_dirty(), s.revision()));
}

#[test]
fn everything_in_the_cells_moves_and_one_undo_brings_it_back() {
    let mut s = session(&[("B2", "4"), ("C2", "=B2*2"), ("B3", "دفتر"), ("E8", "old")]);
    s.set_range_style(
        0,
        1,
        1,
        1,
        1,
        &StylePatch {
            bold: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    s.merge_cells(0, 2, 1, 2, 2).unwrap();
    s.merge_cells(0, 7, 4, 7, 5).unwrap();
    let before = saved(&s);
    cut(&mut s, "B2:C3", "E8");
    let sheet = &s.workbook().sheets[0];
    for cell in ["B2", "C2", "B3"] {
        let c = at(cell);
        assert!(sheet.get_cell(c.start_row, c.start_col).is_none(), "{cell}");
    }
    assert_eq!(sheet.merged_cells, [at("E9:F9")]);
    let style = sheet.get_cell(7, 4).unwrap().style_id;
    assert!(s.workbook().style(style).font.bold);
    assert_eq!(
        (shown(&s, 0, "E8"), shown(&s, 0, "F8")),
        ("4".into(), "8".into())
    );
    assert_eq!(formula(&s, 0, "F8"), "E8*2");
    assert_eq!(shown(&s, 0, "E9"), "دفتر");
    let again = reopened(s.workbook());
    assert_eq!(again.sheets[0].merged_cells, [at("E9:F9")]);

    assert!(s.undo());
    assert!(before == saved(&s));
    assert!(s.redo());
    assert_eq!(formula(&s, 0, "F8"), "E8*2");
}

/// What Excel for Windows did with the same cells.
#[test]
fn references_change_as_they_do_in_excel() {
    let moved = |from, to, input: &str| {
        let mut s = session(&[("B2", "1"), ("T20", input)]);
        cut(&mut s, from, to);
        format!("={}", formula(&s, 0, "T20"))
    };
    for (input, wanted) in [
        ("=B2", "=B8"),
        ("=$B$2", "=$B$8"),
        ("=B$2+$B2", "=B$8+$B8"),
        ("=B2:C3", "=B2:C3"),
        ("=SUM(B2:B6)", "=SUM(B2:B6)"),
        ("=SUM(B1:B2)", "=SUM(B1:B8)"),
        ("=SUM(B:B)", "=SUM(B:B)"),
        ("=SUM(2:2)", "=SUM(2:2)"),
        ("=SUM(A1:E9)", "=SUM(A1:E9)"),
        ("=B8", "=#REF!"),
        (r#"="B2"&B2"#, r#"="B2"&B8"#),
        ("=LOG10(B2)", "=LOG10(B8)"),
    ] {
        assert_eq!(moved("B2", "B8", input), wanted, "{input}");
    }
    // A block that moves by less than its own size.
    assert_eq!(moved("B2:B4", "B3", "=B2+B4+B5"), "=B3+B5+#REF!");
    // Whole columns and rows, in both directions.
    assert_eq!(
        moved("B1:B1048576", "E1", "=SUM(B:B)+SUM($A:C)+E3"),
        "=SUM(E:E)+SUM($A:C)+#REF!"
    );
    assert_eq!(
        moved("A2:XFD3", "A6", "=SUM(2:$3)+SUM(1:3)+A7"),
        "=SUM(6:$7)+SUM(1:7)+#REF!"
    );
    // The end of a range moves out with it, and never leaves cells behind.
    assert_eq!(moved("B2:C2", "D2", "=SUM(A2:C2)"), "=SUM(A2:E2)");
    assert_eq!(moved("B6", "B3", "=SUM(B1:B6)"), "=SUM(B1:B6)");
    assert_eq!(moved("B3", "B1", "=SUM(B6:B3)"), "=SUM(B6:B1)");
}

#[test]
fn cells_can_move_to_another_sheet() {
    let mut s = session(&[
        ("A1", "5"),
        ("B2", "=A1+B3+$A$1+SUM(A:A)+'My 2'!C1"),
        ("B3", "2"),
    ]);
    s.add_sheet("My 2", false).unwrap();
    let name = s.workbook().sheets[0].name.clone();
    // Written after the sheet exists.
    put(&mut s, 0, "B2", "=A1+B3+$A$1+SUM(A:A)+'My 2'!C1");
    put(&mut s, 0, "H1", "=B2+SUM(B1:B3)+SUM(B2:B3)");
    put(&mut s, 1, "A1", &format!("={name}!B2+E5"));
    s.move_range(0, at("B2:B3"), 1, (4, 4)).unwrap();
    // As Excel for Windows writes them.
    assert_eq!(
        formula(&s, 1, "E5"),
        format!("{name}!A1+E6+{name}!$A$1+SUM({name}!A:A)+'My 2'!C1")
    );
    assert_eq!(
        formula(&s, 0, "H1"),
        "'My 2'!E5+SUM(B1:B1)+SUM('My 2'!E5:E6)"
    );
    assert_eq!(formula(&s, 1, "A1"), "'My 2'!E5+#REF!");
    assert!(s.undo());
    assert_eq!(formula(&s, 1, "A1"), format!("{name}!B2+E5"));
}

#[test]
fn values_stay_right_across_sheets() {
    let mut s = session(&[("A1", "5"), ("B2", "=A1+B3"), ("B3", "2"), ("C1", "=B2*10")]);
    s.add_sheet("دفتر", false).unwrap();
    s.move_range(0, at("B2:B3"), 1, (0, 0)).unwrap();
    assert_eq!(formula(&s, 0, "C1"), "'دفتر'!A1*10");
    assert_eq!(
        (shown(&s, 1, "A1"), shown(&s, 0, "C1")),
        ("7".into(), "70".into())
    );
    put(&mut s, 1, "A2", "3");
    assert_eq!(shown(&s, 0, "C1"), "80");
}

#[test]
fn a_right_to_left_sheet_moves_by_column_letter() {
    let mut s = session(&[("B1", "3"), ("A1", "=B1*2")]);
    s.set_sheet_rtl(0, true).unwrap();
    cut(&mut s, "B1", "D4");
    assert_eq!(
        (formula(&s, 0, "A1"), shown(&s, 0, "A1")),
        ("D4*2".into(), "6".into())
    );
}

#[test]
fn charts_follow_the_cells() {
    let mut s = session(&[
        ("A1", "x"),
        ("B1", "n"),
        ("A2", "a"),
        ("B2", "1"),
        ("A3", "b"),
        ("B3", "2"),
    ]);
    s.insert_chart(0, at("A1:B3"), ChartKind::Column).unwrap();
    cut(&mut s, "A1:B3", "D11");
    let wb = reopened(s.workbook());
    let series = &wb.sheets[0].charts[0].series[0];
    assert!(series
        .values_formula
        .as_deref()
        .unwrap()
        .ends_with("$E$12:$E$13"));
    assert!(series
        .categories_formula
        .as_deref()
        .unwrap()
        .ends_with("$D$12:$D$13"));
    assert_eq!(series.cached_values, [1., 2.]);
}

#[test]
fn array_formulas_and_merges_move_whole_or_not_at_all() {
    let xml = include_str!("fixtures/excel-spreadsheet.xml");
    let mut s = session(&[]);
    let clip = jadawel_core::Clip::from_xml_spreadsheet(xml, None).unwrap();
    s.paste(0, at("A1"), &clip, jadawel_core::PasteMode::All)
        .unwrap();
    refused(&mut s, "B9", "K1", "part of an array formula");
    refused(&mut s, "D4", "B10", "part of an array formula");
    // By one row, over its own place.
    cut(&mut s, "B9:B10", "B10");
    let sheet = &s.workbook().sheets[0];
    assert_eq!(
        sheet.get_cell(9, 1).unwrap().array_range,
        Some(at("B10:B11"))
    );
    assert_eq!(
        (shown(&s, 0, "B10"), shown(&s, 0, "B11")),
        ("8".into(), "10".into())
    );

    let mut s = session(&[("A1", "t"), ("D1", "x")]);
    s.merge_cells(0, 0, 0, 0, 1).unwrap();
    refused(&mut s, "A1", "A5", PASTE_MERGE_MESSAGE);
    refused(&mut s, "D1", "B1", PASTE_MERGE_MESSAGE);
    refused(&mut s, "A1:B1", "XFD1", MOVE_SPACE_MESSAGE);
    cut(&mut s, "A1:B1", "B1");
    assert_eq!(s.workbook().sheets[0].merged_cells, [at("B1:C1")]);
}

/// The workbook as a file has it that is only calculated on request.
fn on_request(s: &EditSession) -> EditSession {
    let mut wb = s.workbook().clone();
    wb.calculation.mode = Mode::Manual;
    let wb = reopened(&wb);
    assert_eq!(wb.calculation.mode, Mode::Manual);
    EditSession::from_workbook(wb)
}

fn column(s: &EditSession, name: &str) -> [String; 4] {
    [1, 2, 3, 4].map(|row| shown(s, 0, &format!("{name}{row}")))
}

#[test]
fn a_file_calculated_on_request_loses_nothing_to_its_results() {
    let made = session(&[("A1", "50"), ("C1", "=SEQUENCE(3)")]);
    let mut s = on_request(&made);
    assert_eq!(column(&s, "C"), ["1", "2", "3", ""]);
    refused(&mut s, "A1", "C2", INPUT_SPILL_MESSAGE);
    refused(&mut s, "C1", "E1", MOVE_RESULTS_MESSAGE);
    refused(&mut s, "C2:C3", "E1", MOVE_RESULTS_MESSAGE);
    assert!(!s.can_undo() && !s.can_redo());
    s.recalculate_with_date(None).unwrap();
    assert_eq!(shown(&s, 0, "A1"), "50");
    assert_eq!(column(&s, "C"), ["1", "2", "3", ""]);
    assert_eq!(column(&s, "E"), ["", "", "", ""]);
}

#[test]
fn a_formula_and_its_results_move_in_a_file_calculated_on_request() {
    let mut made = session(&[("A1", "50"), ("C1", "=SEQUENCE(3)"), ("G1", "=SUM(C1#)")]);
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    made.set_range_style(0, 1, 2, 1, 2, &bold).unwrap();
    for (to, name, wanted) in [
        ("E1", "E", ["1", "2", "3", ""]),
        ("C2", "C", ["", "1", "2", "3"]),
    ] {
        let mut s = on_request(&made);
        cut(&mut s, "C1:C3", to);
        assert_eq!(column(&s, name), wanted);
        // A file has another name for `E1#`, and a formula from one keeps it.
        let follows = |s: &EditSession| {
            let stored = formula(s, 0, "G1");
            assert_eq!(stored, format!("SUM(_xlfn.ANCHORARRAY({to}))"));
            assert_eq!(shown_formula(&stored), format!("SUM({to}#)"));
            assert_eq!(shown(s, 0, "G1"), "6");
        };
        follows(&s);
        let is_bold = |s: &EditSession| {
            let (wb, at) = (s.workbook(), at(to));
            let cell = wb.sheets[0].get_cell(at.start_row + 1, at.start_col);
            wb.style(cell.unwrap().style_id).font.bold
        };
        assert!(is_bold(&s));
        // The file has the same results, and a calculation finds them again.
        let mut again = EditSession::from_workbook(reopened(s.workbook()));
        for s in [&mut s, &mut again] {
            assert_eq!(column(s, name), wanted);
            follows(s);
            s.recalculate_with_date(None).unwrap();
            assert_eq!(column(s, name), wanted);
            follows(s);
            assert!(is_bold(s));
        }
    }
}

#[test]
fn results_do_not_move_into_a_table() {
    let mut made = session(&[
        ("A1", "Price"),
        ("A2", "4"),
        ("A4", "5"),
        ("F1", "=SEQUENCE(2)"),
    ]);
    made.create_table(0, 0, 0, 3, 1, TableCreateOptions::default())
        .unwrap();
    let mut s = on_request(&made);
    refused(&mut s, "F1:F2", "B2", "table");
    cut(&mut s, "F1:F2", "H1");
    assert_eq!(column(&s, "H"), ["1", "2", "", ""]);
}

#[test]
fn filters_and_tables_are_left_whole() {
    let mut s = session(&[
        ("A1", "k"),
        ("A2", "a"),
        ("A3", "b"),
        ("A4", "a"),
        ("F2", "1"),
        ("F3", "2"),
    ]);
    s.filter_values(0, at("A1:A4"), 0, ["a".into()].into())
        .unwrap();
    refused(&mut s, "A2:A4", "C2", MOVE_FILTER_MESSAGE);
    refused(&mut s, "F2", "F3", MOVE_FILTER_MESSAGE);
    refused(&mut s, "A1", "C1", MOVE_HEADER_MESSAGE);
    refused(&mut s, "F2", "A1", MOVE_HEADER_MESSAGE);
    cut(&mut s, "A2", "C2");
    assert_eq!(shown(&s, 0, "C2"), "a");

    let mut s = session(&[("A1", "Price"), ("A2", "4"), ("A3", "5"), ("F1", "x")]);
    s.create_table(0, 0, 0, 2, 1, TableCreateOptions::default())
        .unwrap();
    refused(&mut s, "A1:B3", "H1", MOVE_HEADER_MESSAGE);
    refused(&mut s, "F1", "B1", MOVE_HEADER_MESSAGE);
    put(&mut s, 0, "B2", "=[@Price]*2");
    let name = s.workbook().sheets[0].tables[0].display_name.clone();
    cut(&mut s, "B2", "D2");
    assert_eq!(formula(&s, 0, "D2"), format!("{name}[@Price]*2"));
}
