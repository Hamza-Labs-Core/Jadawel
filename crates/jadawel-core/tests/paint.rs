// SPDX-License-Identifier: MPL-2.0
//! Copy how cells look, without what is in them.
use jadawel_core::edit::{PAINT_SPACE_MESSAGE, PAINT_WHOLE_MESSAGE};
use jadawel_core::model::MergedRange;
use jadawel_core::{CellLook, EditSession, PaintReport, StylePatch};

mod cells;
use cells::{at, filter, formula, merge, put, reopened, restyle, saved, session, shown, style};

fn bold() -> StylePatch {
    StylePatch {
        bold: Some(true),
        ..StylePatch::default()
    }
}

fn italic() -> StylePatch {
    StylePatch {
        italic: Some(true),
        ..StylePatch::default()
    }
}

fn look(s: &EditSession, range: &str) -> CellLook {
    CellLook::of(s.workbook(), 0, at(range)).unwrap()
}

fn paint(s: &mut EditSession, to: &str, look: &CellLook) -> PaintReport {
    s.paint(0, at(to), look).unwrap()
}

fn refused(s: &mut EditSession, to: &str, look: &CellLook) -> String {
    let before = saved(s);
    let undo = s.can_undo();
    let error = s.paint(0, at(to), look).unwrap_err();
    assert!(before == saved(s), "a refused format changed something");
    assert_eq!(undo, s.can_undo());
    error.to_string()
}

/// Bold (B) and italic (I) of each cell, also of empty ones.
fn looks(s: &EditSession, sheet: usize, cells: &[&str]) -> Vec<&'static str> {
    let wb = s.workbook();
    let sheet = &wb.sheets[sheet];
    let one = |cell: &&str| {
        let MergedRange {
            start_row: row,
            start_col: col,
            ..
        } = at(cell);
        let id = sheet.get_cell(row, col).map(|cell| cell.style_id);
        let font = &wb
            .style(id.or(sheet.empty_style(row, col)).unwrap_or(0))
            .font;
        match (font.bold, font.italic) {
            (true, true) => "BI",
            (true, false) => "B",
            (false, true) => "I",
            (false, false) => "",
        }
    };
    cells.iter().map(one).collect()
}

#[test]
fn the_look_is_repeated_and_the_contents_stay() {
    let mut s = session(&[("A1", "1"), ("A2", "2"), ("C1", "x"), ("C2", "=A1+A2")]);
    restyle(&mut s, "A1", bold());
    restyle(&mut s, "A2", italic());
    let look = look(&s, "A1:A2");
    let before = saved(&s);
    // One cell stands for as many as were copied.
    let report = paint(&mut s, "E1", &look);
    assert_eq!(report.range, at("E1:E2"));
    assert_eq!(looks(&s, 0, &["E1", "E2", "E3"]), ["B", "I", ""]);
    let report = paint(&mut s, "C1:C5", &look);
    assert_eq!(report.range, at("C1:C5"));
    let all = ["C1", "C2", "C3", "C4", "C5", "C6"];
    assert_eq!(looks(&s, 0, &all), ["B", "I", "B", "I", "B", ""]);
    assert_eq!((shown(&s, "C1"), shown(&s, "C2")), ("x".into(), "3".into()));
    assert!(formula(&s, "C2").contains("A1+A2"));
    // It is ordinary formatting in the file.
    let again = EditSession::from_workbook(reopened(s.workbook()));
    assert_eq!(looks(&again, 0, &all), ["B", "I", "B", "I", "B", ""]);
    assert!(s.undo() && s.undo());
    assert!(before == saved(&s), "one undo for each");
}

#[test]
fn it_stays_as_it_was_copied_and_takes_formats_away_too() {
    let mut s = session(&[("A1", "1"), ("B1", "2")]);
    let plain = look(&s, "A1");
    restyle(&mut s, "A1:B1", bold());
    paint(&mut s, "B1", &plain);
    assert_eq!(looks(&s, 0, &["A1", "B1"]), ["B", ""]);
}

#[test]
fn sheets_keep_their_direction() {
    let mut s = session(&[("A1", "1")]);
    restyle(&mut s, "A1", bold());
    let second = s.add_sheet("ورقة", true).unwrap();
    let look = look(&s, "A1");
    s.paint(second, at("B2:C2"), &look).unwrap();
    assert_eq!(looks(&s, second, &["A2", "B2", "C2"]), ["", "B", "B"]);
    let sheets = &s.workbook().sheets;
    assert!(!sheets[0].right_to_left && sheets[second].right_to_left);
}

#[test]
fn cells_are_merged_only_where_that_hides_nothing() {
    let mut s = session(&[("A1", "Title"), ("D5", "a"), ("E5", "b")]);
    restyle(&mut s, "A1", bold());
    merge(&mut s, "A1:B1");
    let look = look(&s, "A1:B1");
    assert_eq!(paint(&mut s, "D1", &look).merges_left, 0);
    assert!(s.workbook().sheets[0].merged_cells.contains(&at("D1:E1")));
    // Again on the merged cell.
    assert_eq!(paint(&mut s, "D1:E1", &look).merges_left, 0);
    let report = paint(&mut s, "D5", &look);
    assert_eq!((report.merges_left, report.range), (1, at("D5:E5")));
    assert!(!s.workbook().sheets[0].merged_cells.contains(&at("D5:E5")));
    assert_eq!((shown(&s, "D5"), shown(&s, "E5")), ("a".into(), "b".into()));
    assert!(style(&s, "D5").font.bold);
}

#[test]
fn whole_columns_bring_their_width_and_the_format_of_empty_cells() {
    let mut s = session(&[("A1", "Name"), ("A3", "x"), ("E3", "y")]);
    restyle(&mut s, "A1:A1048576", bold());
    restyle(&mut s, "A3", italic());
    s.set_col_width(0, 0, 151.).unwrap();
    let column = look(&s, "A1:A1048576");
    assert_eq!(column.whole(), Some(true));
    let report = paint(&mut s, "E2", &column);
    assert_eq!(report.range, at("E1:E1048576"));
    let all = ["D3", "E1", "E3", "E9", "E900000", "F3"];
    assert_eq!(looks(&s, 0, &all), ["", "B", "BI", "B", "B", ""]);
    let width = |s: &EditSession, col| s.workbook().sheets[0].col_width_px(col);
    assert_eq!(width(&s, 4), width(&s, 0));
    assert_eq!(shown(&s, "E3"), "y");
    assert!(s.undo());
    assert_eq!(looks(&s, 0, &all), [""; 6]);
    assert_ne!(width(&s, 4), width(&s, 0));

    // One cell can fill a column, and several rows have no place there.
    let cell = look(&s, "A3");
    paint(&mut s, "C1:C1048576", &cell);
    assert_eq!(looks(&s, 0, &["C1", "C77", "D1"]), ["BI", "BI", ""]);
    let two = look(&s, "A2:A3");
    let message = refused(&mut s, "C1:C1048576", &two);
    assert!(message.contains(PAINT_WHOLE_MESSAGE), "{message}");
}

#[test]
fn whole_rows_go_on_rows() {
    let mut s = session(&[("A1", "1"), ("B4", "2")]);
    restyle(&mut s, "A1:XFD1", bold());
    s.set_row_height(0, 0, 61.).unwrap();
    let row = look(&s, "A1:XFD1");
    assert_eq!(row.whole(), Some(false));
    let report = paint(&mut s, "A4:A5", &row);
    assert_eq!(report.range, at("A4:XFD5"));
    let all = ["B3", "B4", "XFD5", "B6"];
    assert_eq!(looks(&s, 0, &all), ["", "B", "B", ""]);
    let height = |row| s.workbook().sheets[0].row_height_px(row);
    assert_eq!((height(3), height(4)), (height(0), height(0)));
}

#[test]
fn there_must_be_room_for_it() {
    let mut s = session(&[("A1", "1")]);
    restyle(&mut s, "A1", bold());
    let look = look(&s, "A1:B2");
    for to in ["XFD1", "A1048576"] {
        let message = refused(&mut s, to, &look);
        assert!(message.contains(PAINT_SPACE_MESSAGE), "{to}: {message}");
    }
}

#[test]
fn rows_that_a_filter_hides_stay_as_they_are() {
    let cells = [
        ("A1", "n"),
        ("A2", "1"),
        ("A3", "2"),
        ("A4", "3"),
        ("A5", "4"),
    ];
    let mut s = session(&cells);
    restyle(&mut s, "A1", bold());
    restyle(&mut s, "A2:A3", italic());
    filter(&mut s, "A1:A5", 0, &["1", "3"]);
    // The third row is not there for the copy, and does not get a format.
    let copied = look(&s, "A1:A4");
    paint(&mut s, "C1:C5", &copied);
    let all = ["C1", "C2", "C3", "C4", "C5"];
    assert_eq!(looks(&s, 0, &all), ["B", "I", "", "", ""]);
    let one = look(&s, "A1");
    paint(&mut s, "D1:D5", &one);
    let all = ["D1", "D2", "D3", "D4", "D5"];
    assert_eq!(looks(&s, 0, &all), ["B", "B", "", "B", ""]);
}

#[test]
fn codes_stay_text() {
    let mut s = session(&[("A1", "1")]);
    put(&mut s, "C1", "'007");
    restyle(&mut s, "A1", bold());
    let before = style(&s, "C1").quote_prefix;
    let look = look(&s, "A1");
    paint(&mut s, "C1", &look);
    assert_eq!(style(&s, "C1").quote_prefix, before);
    assert!(style(&s, "C1").font.bold);
    assert_eq!(shown(&s, "C1"), "007");
}
