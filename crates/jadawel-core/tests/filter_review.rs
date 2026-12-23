// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    model::{Cell, CellValue, MergedRange},
    write_xlsx, EditSession, FillDirection, SecurityLimits, StylePatch,
};
fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("rows.xlsx"), &SecurityLimits::default()).unwrap()
}
fn seed() -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (i, (name, value)) in [
        ("Flag", "Qty"),
        ("keep", "30"),
        ("drop", "200"),
        ("keep", "10"),
    ]
    .into_iter()
    .enumerate()
    {
        s.set_cell_input(0, i as u32, 0, name).unwrap();
        s.set_cell_input(0, i as u32, 1, value).unwrap();
    }
    s
}
fn apply(s: &mut EditSession) {
    s.filter_values(
        0,
        MergedRange::clamped(0, 0, 3, 1),
        0,
        ["keep".into()].into_iter().collect(),
    )
    .unwrap();
}
fn filtered() -> EditSession {
    let mut s = seed();
    apply(&mut s);
    s
}
fn number(s: &EditSession, r: u32, c: u32) -> Option<f64> {
    s.workbook().sheets[0]
        .get_cell(r, c)
        .and_then(|c| c.value.as_f64())
}
#[test]
fn clear_visible_only() {
    let mut s = filtered();
    s.clear_range(0, 1, 1, 3, 1).unwrap();
    assert_eq!(number(&s, 2, 1), Some(200.));
    assert_eq!(number(&s, 3, 1), None);
}
#[test]
fn fill_visible_only() {
    let mut s = filtered();
    s.fill_range(0, 1, 1, 3, 1, FillDirection::Down).unwrap();
    assert_eq!(number(&s, 2, 1), Some(200.));
    assert_eq!(number(&s, 3, 1), Some(30.));
}
#[test]
fn format_visible_only() {
    let mut s = filtered();
    s.set_range_style(
        0,
        1,
        1,
        3,
        1,
        &StylePatch {
            bold: Some(true),
            num_fmt_code: Some(Some("0.00".into())),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(s.workbook().sheets[0].get_cell(2, 1).unwrap().style_id, 0);
}
#[test]
fn visible_row_deletion() {
    let mut s = filtered();
    s.delete_rows(0, 1, 3).unwrap();
    assert_eq!(number(&s, 1, 1), Some(200.));
}
#[test]
fn insert_does_not_target_hidden_rows() {
    let mut s = filtered();
    assert!(s.insert_rows(0, 2, 1).is_err());
}
#[test]
fn visible_sort() {
    let mut s = filtered();
    s.sort_rows(0, 1, 3, 1, false).unwrap();
    assert_eq!(number(&s, 2, 1), Some(200.));
    assert_eq!(number(&s, 1, 1), Some(10.));
}
#[test]
fn remove_criteria() {
    let mut s = filtered();
    s.delete_cols(0, 0, 1).unwrap();
    assert!(!s.workbook().sheets[0].is_row_hidden(2));
}
#[test]
fn remove_header() {
    let mut s = filtered();
    s.delete_rows(0, 0, 1).unwrap();
    assert!(s.workbook().sheets[0].auto_filter.is_none());
    assert!(!s.workbook().sheets[0].is_row_hidden(1));
}
#[test]
fn legacy_clear() {
    let mut s = open(include_bytes!("filters/op-deletecol.xlsx"));
    s.clear_filter(0).unwrap();
    assert!(!s.workbook().sheets[0].is_row_hidden(2));
}
#[test]
fn uncached_sort() {
    let mut s = open(include_bytes!("filters/presorted.xlsx"));
    s.sort_rows(0, 1, 4, 2, true).unwrap();
    assert_eq!(number(&s, 1, 1), Some(400.));
}
#[test]
fn unsafe_metadata() {
    let mut s = open(include_bytes!("filters/records.xlsx"));
    let err = s.sort_rows(0, 1, 4, 0, false).unwrap_err().to_string();
    for word in ["comment", "link", "conditional"] {
        assert!(err.contains(word));
    }
}
#[test]
fn copy_and_find() {
    let s = filtered();
    let b = s.workbook();
    let sh = &b.sheets[0];
    assert_eq!(sh.range_to_tsv(1, 1, 3, 1, b), "30\n10");
    assert!(sh.find_cells("200", b).is_empty());
}
#[test]
fn subtotal() {
    let mut s = seed();
    s.set_cell_input(0, 0, 2, "=SUBTOTAL(9,B2:B4)").unwrap();
    apply(&mut s);
    assert_eq!(number(&s, 0, 2), Some(40.));
    s.clear_filter(0).unwrap();
    assert_eq!(number(&s, 0, 2), Some(240.));
}
#[test]
fn case() {
    let mut s = seed();
    s.set_cell_input(0, 1, 0, "KEEP").unwrap();
    apply(&mut s);
    assert!(!s.workbook().sheets[0].is_row_hidden(1));
}
#[test]
fn obsolete_sort() {
    use std::io::{Cursor, Read};
    let mut s = open(include_bytes!("filters/presorted.xlsx"));
    s.sort_rows(0, 1, 4, 0, false).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(write_xlsx(s.workbook()).unwrap())).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(!xml.contains("sortCondition"));
}
#[test]
fn compact_history() {
    let mut b = seed().workbook().clone();
    for r in 1..=50000 {
        for c in 0..3 {
            b.sheets[0].set_cell(
                r,
                c,
                Cell {
                    value: CellValue::Number(if c == 0 { (r % 2) as f64 } else { r as f64 }),
                    ..Default::default()
                },
            );
        }
    }
    let mut s = EditSession::from_workbook(b);
    s.sort_rows(0, 1, 50000, 1, true).unwrap();
    s.filter_values(
        0,
        MergedRange::clamped(0, 0, 50000, 2),
        0,
        ["1".into()].into_iter().collect(),
    )
    .unwrap();
    assert!(s.undo());
    assert_eq!(number(&s, 1, 1), Some(50000.));
    assert!(s.undo());
    assert_eq!(number(&s, 1, 1), Some(1.));
    assert!(s.redo() && s.redo());
    assert!(s.workbook().sheets[0].is_row_hidden(1));
}

#[test]
fn unsupported_formula_stops_sort() {
    let mut s = seed();
    s.set_cell_input(0, 1, 1, "=UNIMPLEMENTED(1)").unwrap();
    assert!(s
        .sort_rows(0, 1, 3, 1, false)
        .unwrap_err()
        .to_string()
        .contains("formula"));
}

#[test]
fn fill_down_uses_previous_visible_source() {
    let mut s = filtered();
    s.fill_range(0, 3, 1, 3, 1, FillDirection::Down).unwrap();
    assert_eq!(number(&s, 3, 1), Some(30.));
}
#[test]
fn merges_cannot_cross_a_filtered_row() {
    let mut s = filtered();
    assert!(s.merge_cells(0, 1, 1, 3, 1).is_err());
}
#[test]
fn horizontal_fill_and_batched_search_skip_hidden_records() {
    let mut s = filtered();
    s.fill_range(0, 1, 1, 3, 2, FillDirection::Right).unwrap();
    assert_eq!(number(&s, 2, 2), None);
    assert_eq!(number(&s, 3, 2), Some(10.));
    let b = s.workbook();
    assert!(b.sheets[0]
        .find_cells_batch("200", b, None, 100)
        .0
        .is_empty());
}

const TABLE: &[u8] = include_bytes!("fixtures/filtered-table.xlsx");

#[test]
fn selection_commands_respect_both_filter_kinds() {
    for table in [false, true] {
        let make = || if table { open(TABLE) } else { filtered() };
        let mut s = make();
        let source = number(&s, 1, 1).unwrap();
        let b = s.workbook();
        let sh = &b.sheets[0];
        assert_eq!(
            sh.range_to_tsv(1, 1, 3, 1, b),
            if table { "10\n30" } else { "30\n10" }
        );
        assert!(sh.find_cells("200", b).is_empty());
        assert!(sh.find_cells_batch("200", b, None, 100).0.is_empty());
        assert!(s.insert_rows(0, 2, 1).is_err());
        assert!(s.merge_cells(0, 1, 4, 3, 4).is_err());
        s.clear_range(0, 1, 1, 3, 1).unwrap();
        assert_eq!(number(&s, 2, 1), Some(200.));
        assert_eq!(number(&s, 3, 1), None);
        let mut s = make();
        s.fill_range(0, 1, 1, 3, 1, FillDirection::Down).unwrap();
        assert_eq!(number(&s, 2, 1), Some(200.));
        assert_eq!(number(&s, 3, 1), Some(source));
        let mut s = make();
        s.fill_range(0, 1, 1, 3, 2, FillDirection::Right).unwrap();
        assert_eq!(number(&s, 3, 2), number(&s, 3, 1));
        assert_ne!(number(&s, 2, 2), Some(200.));
        let mut s = make();
        s.set_range_style(
            0,
            1,
            1,
            3,
            1,
            &StylePatch {
                bold: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(s.workbook().sheets[0].get_cell(2, 1).unwrap().style_id, 0);
        assert_ne!(s.workbook().sheets[0].get_cell(3, 1).unwrap().style_id, 0);
        let mut s = make();
        if table {
            assert!(s.sort_rows(0, 1, 3, 1, false).is_err())
        } else {
            s.sort_rows(0, 1, 3, 1, false).unwrap();
        }
        assert_eq!(number(&s, 2, 1), Some(200.));
        let mut s = make();
        s.delete_rows(0, 1, 3).unwrap();
        assert_eq!(number(&s, 1, 1), Some(200.));
        assert!(s.workbook().sheets[0].is_row_hidden(1));
        assert!(s.undo());
        assert_eq!(number(&s, 2, 1), Some(200.));
        assert_eq!(number(&s, 1, 1), Some(source));
    }
}

#[test]
fn subtotal_distinguishes_table_filter_from_manually_hidden_rows() {
    let mut s = open(TABLE);
    s.set_cell_input(0, 1, 1, "12").unwrap();
    for col in [3, 4, 5, 7] {
        assert_eq!(number(&s, 0, col), Some(42.), "column {col}");
    }
    let mut book = s.workbook().clone();
    book.sheets[0].rows.entry(3).or_default().hidden = true;
    let mut s = open(&write_xlsx(&book).unwrap());
    s.set_cell_input(0, 1, 1, "11").unwrap();
    for col in [3, 5] {
        assert_eq!(number(&s, 0, col), Some(41.));
    }
    for col in [4, 7] {
        assert_eq!(number(&s, 0, col), Some(11.));
    }
}
