// SPDX-License-Identifier: MPL-2.0
//! Cells by their names, for the tests of copying and pasting.
#![allow(dead_code)]
use jadawel_core::{
    model::{CellValue, MergedRange, Workbook},
    parse_bytes, write_xlsx, Clip, EditSession, PasteMode, PasteReport, SecurityLimits, StylePatch,
};
use std::collections::BTreeSet;

/// `B2` or `B2:D5`.
pub fn at(range: &str) -> MergedRange {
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

pub fn session(cells: &[(&str, &str)]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (cell, input) in cells {
        put(&mut s, cell, input);
    }
    s
}

pub fn put(s: &mut EditSession, cell: &str, input: &str) {
    let c = at(cell);
    s.set_cell_input(0, c.start_row, c.start_col, input)
        .unwrap();
}

pub fn copy(s: &EditSession, range: &str) -> Clip {
    let wb = s.workbook();
    Clip::copy(wb, &wb.sheets[0], at(range))
}

pub fn paste(s: &mut EditSession, to: &str, clip: &Clip) -> PasteReport {
    s.paste(0, at(to), clip, PasteMode::All).unwrap()
}

pub fn refused(s: &mut EditSession, to: &str, clip: &Clip) -> String {
    let before = saved(s);
    let (dirty, undo) = (s.is_dirty(), s.can_undo());
    let error = s.paste(0, at(to), clip, PasteMode::All).unwrap_err();
    assert!(before == saved(s), "a refused paste changed something");
    assert_eq!((dirty, undo), (s.is_dirty(), s.can_undo()));
    error.to_string()
}

pub fn value(s: &EditSession, cell: &str) -> CellValue {
    let c = at(cell);
    s.workbook().sheets[0]
        .get_cell(c.start_row, c.start_col)
        .map_or(CellValue::Empty, |cell| cell.value.clone())
}

/// The value as the sheet shows it.
pub fn shown(s: &EditSession, cell: &str) -> String {
    let c = at(cell);
    let style = s.workbook().sheets[0]
        .get_cell(c.start_row, c.start_col)
        .map_or(0, |cell| cell.style_id);
    s.workbook().format_cell_value(&value(s, cell), style)
}

pub fn formula(s: &EditSession, cell: &str) -> String {
    let c = at(cell);
    s.workbook().sheets[0]
        .get_cell(c.start_row, c.start_col)
        .and_then(|cell| cell.formula.as_deref())
        .unwrap_or_default()
        .to_owned()
}

pub fn style<'a>(s: &'a EditSession, cell: &str) -> &'a jadawel_core::model::CellStyle {
    let c = at(cell);
    let id = s.workbook().sheets[0]
        .get_cell(c.start_row, c.start_col)
        .map_or(0, |cell| cell.style_id);
    s.workbook().style(id)
}

pub fn restyle(s: &mut EditSession, range: &str, patch: StylePatch) {
    let r = at(range);
    s.set_range_style(0, r.start_row, r.start_col, r.end_row, r.end_col, &patch)
        .unwrap();
}

pub fn merge(s: &mut EditSession, range: &str) {
    let r = at(range);
    s.merge_cells(0, r.start_row, r.start_col, r.end_row, r.end_col)
        .unwrap();
}

/// Everything that is saved.
pub fn saved(s: &EditSession) -> Vec<u8> {
    write_xlsx(s.workbook()).unwrap()
}

pub fn filter(s: &mut EditSession, range: &str, column: u32, values: &[&str]) {
    let values: BTreeSet<String> = values.iter().map(|v| (*v).into()).collect();
    s.filter_values(0, at(range), column, values).unwrap();
}

pub fn column(s: &EditSession, col: &str, rows: std::ops::RangeInclusive<u32>) -> Vec<String> {
    rows.map(|r| shown(s, &format!("{col}{r}"))).collect()
}

/// The first sheet, in the order that a file has it.
pub fn reopened(wb: &Workbook) -> Workbook {
    let bytes = write_xlsx(wb).unwrap();
    parse_bytes(&bytes, Some("again.xlsx"), &SecurityLimits::default()).unwrap()
}
