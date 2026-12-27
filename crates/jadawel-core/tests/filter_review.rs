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
fn empty_legacy_filter_has_no_criteria_to_clear() {
    let mut s = open(include_bytes!("filters/op-deletecol.xlsx"));
    assert!(s.workbook().sheets[0]
        .auto_filter
        .as_ref()
        .unwrap()
        .columns
        .is_empty());
    s.clear_filter(0).unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(2));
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
    assert!(err.contains("hyperlink"), "{err}");
    // Comments and formatting rules can follow sorted rows.
    assert!(!err.contains("comment"), "{err}");
    assert!(!err.contains("conditional"), "{err}");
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

#[test]
fn overlapping_filters_keep_independent_ownership() {
    let mut s = open(include_bytes!("fixtures/both.xlsx"));
    s.clear_filter(0).unwrap();
    let sh = &s.workbook().sheets[0];
    assert!(sh.is_row_hidden(2) && !sh.is_row_hidden(3) && sh.is_row_hidden(4));
    for col in 5..=8 {
        assert_eq!(number(&s, 0, col), Some(90.));
    }
    s.clear_range(0, 1, 1, 5, 1).unwrap();
    assert_eq!(number(&s, 2, 1), Some(200.));
    assert_eq!(number(&s, 4, 1), Some(400.));
    assert!(s.undo() && s.undo());
    assert!(s.workbook().sheets[0].is_row_hidden(3));
    assert!(s.redo());
    assert!(!s.workbook().sheets[0].is_row_hidden(3));
}

#[test]
fn all_matching_table_still_skips_manually_hidden_records() {
    let make = || open(include_bytes!("fixtures/allmatch.xlsx"));
    let mut s = make();
    let b = s.workbook();
    assert_eq!(b.sheets[0].range_to_tsv(1, 1, 5, 1, b), "10\n200\n400\n50");
    s.clear_range(0, 1, 1, 5, 1).unwrap();
    assert_eq!(number(&s, 3, 1), Some(30.));
    let mut s = make();
    s.fill_range(0, 1, 1, 5, 1, FillDirection::Down).unwrap();
    assert_eq!(number(&s, 3, 1), Some(30.));
    let mut s = make();
    s.delete_rows(0, 1, 4).unwrap();
    assert_eq!(number(&s, 1, 1), Some(30.));
    assert!(s.workbook().sheets[0].is_row_hidden(1));
}

#[test]
fn deleting_filter_column_releases_only_its_records() {
    for (bytes, manual) in [
        (include_bytes!("fixtures/list.xlsx").as_slice(), false),
        (include_bytes!("fixtures/manual.xlsx").as_slice(), true),
    ] {
        let mut s = open(bytes);
        s.delete_cols(0, 0, 1).unwrap();
        for r in 1..=5 {
            assert_eq!(s.workbook().sheets[0].is_row_hidden(r), manual && r == 3);
        }
        assert!(s.undo());
        assert!(s.workbook().sheets[0].is_row_hidden(2));
        assert!(s.redo());
        assert!(!s.workbook().sheets[0].is_row_hidden(2));
    }
}

#[test]
fn matching_edits_do_not_become_manual_hides_on_reopen() {
    let mut s = open(include_bytes!("fixtures/both.xlsx"));
    s.set_cell_input(0, 2, 0, "keep").unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    s.set_cell_input(0, 2, 4, "keep").unwrap();
    let mut s = open(&write_xlsx(s.workbook()).unwrap());
    s.clear_filter(0).unwrap();
    assert!(!s.workbook().sheets[0].is_row_hidden(2));
    assert!(s.workbook().sheets[0].is_row_hidden(4));
}

#[test]
fn clearing_the_worksheet_twice_leaves_the_table_list_until_selected() {
    let mut s = open(include_bytes!("fixtures/both.xlsx"));
    s.clear_filter(0).unwrap();
    let revision = s.revision();
    s.clear_filter(0).unwrap();
    s.clear_filter_at(0, Some((0, 4))).unwrap(); // E1, the former worksheet header
    assert_eq!(s.revision(), revision);
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    assert_eq!(number(&s, 0, 5), Some(90.));

    s.clear_filter_at(0, Some((0, 0))).unwrap(); // A1, the table header
    assert!(!s.workbook().sheets[0].has_filter());
    assert_eq!(number(&s, 0, 5), Some(690.));
    assert!(s.undo());
    assert_eq!(number(&s, 0, 5), Some(90.));
    assert!(s.undo());
    assert_eq!(number(&s, 0, 5), Some(60.));
}

#[test]
fn mixed_filter_edits_match_fresh_evaluation() {
    // Fixed seed makes any failing history reproducible. Evaluate from source
    // cell values, independently of the saved hidden flags and cached row sets.
    let mut seed = 2917u32;
    let mut s = open(include_bytes!("fixtures/both.xlsx"));
    for step in 0..128 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let sh = &s.workbook().sheets[0];
        let top = sh.tables[0].range.start_row;
        let left = sh.tables[0].range.start_col;
        let col = left + 4;
        match seed >> 29 {
            0 => s.clear_filter(0).unwrap(),
            1 => s
                .filter_values(
                    0,
                    MergedRange::clamped(top, col, top + 5, col),
                    col,
                    ["keep".into()].into_iter().collect(),
                )
                .unwrap(),
            2 => {
                s.insert_rows(0, 0, 1).unwrap();
            }
            3 if top > 0 => {
                s.delete_rows(0, 0, 1).unwrap();
            }
            4 => {
                s.insert_cols(0, 0, 1).unwrap();
            }
            5 if left > 0 => {
                s.delete_cols(0, 0, 1).unwrap();
            }
            6 => {
                s.undo();
            }
            _ => {
                s.redo();
            }
        }
        let b = s.workbook();
        let sh = &b.sheets[0];
        let table = &sh.tables[0];
        let (first, last) = table.data_row_bounds().unwrap();
        for r in first..=last {
            let excluded = sh.formatted_cell_text(r, table.range.start_col, b) == "drop"
                || sh
                    .auto_filter
                    .as_ref()
                    .is_some_and(|f| sh.formatted_cell_text(r, f.range.start_col, b) == "drop");
            assert_eq!(sh.is_row_hidden(r), excluded, "step {step}, row {r}");
        }
    }
}

#[test]
fn arrows_without_criteria_preserve_manual_hiding() {
    let mut s = open(include_bytes!("fixtures/arrows.xlsx"));
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    s.clear_filter(0).unwrap();
    assert!(s.workbook().sheets[0].is_row_hidden(2));
    assert!(s.undo() && s.redo());
    let reopened = open(&write_xlsx(s.workbook()).unwrap());
    assert!(reopened.workbook().sheets[0].is_row_hidden(2));
}

#[test]
fn formula_filter_keys_use_recalculated_values_before_save() {
    for dependent in [false, true] {
        let mut s = open(include_bytes!("fixtures/sheet.xlsx"));
        assert!(s.workbook().sheets[0].is_row_hidden(2));
        if dependent {
            s.set_cell_input(0, 0, 9, "drop").unwrap();
            s.set_cell_input(0, 2, 4, "=J1").unwrap();
            assert!(s.workbook().sheets[0].is_row_hidden(2));
            s.set_cell_input(0, 0, 9, "keep").unwrap();
        } else {
            s.set_cell_input(0, 2, 4, "=\"keep\"").unwrap();
        }
        assert!(!s.workbook().sheets[0].is_row_hidden(2));
        assert_eq!(number(&s, 0, 5), Some(660.));
        let mut reopened = open(&write_xlsx(s.workbook()).unwrap());
        reopened.clear_filter(0).unwrap();
        assert!(!reopened.workbook().sheets[0].is_row_hidden(2));
    }
}

/// A file of Excel has `_x000D_` for a letter that XML does not keep, also among the values
/// that a filter shows.
#[test]
fn values_with_letters_that_xml_does_not_keep_stay_visible() {
    let shown = ["abc\r", "x\ny", "_x0041_"];
    let mut s = EditSession::new_blank(false);
    for (row, text) in (0..).zip([
        "Name",
        "=\"abc\"&CHAR(13)",
        "other",
        "=\"x\"&CHAR(10)&\"y\"",
        "'_x0041_",
    ]) {
        s.set_cell_input(0, row, 0, text).unwrap();
    }
    let filter = |s: &mut EditSession| {
        let values = shown.map(String::from).into_iter().collect();
        let end = s.workbook().sheets[0].max_row;
        s.filter_values(0, MergedRange::clamped(0, 0, end, 0), 0, values)
            .unwrap();
    };
    let check = |s: &EditSession| {
        let sheet = &s.workbook().sheets[0];
        for row in 1..=sheet.max_row {
            let text = sheet.formatted_cell_text(row, 0, s.workbook());
            assert_eq!(sheet.is_row_hidden(row), text == "other", "{text:?}");
        }
    };
    filter(&mut s);
    check(&s);
    s.insert_rows(0, 6, 1).unwrap();
    check(&s);
    // Saved from our own list the first time, and into that of the file the second time.
    for _ in 0..2 {
        let bytes = write_xlsx(s.workbook()).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let mut xml = String::new();
        let mut part = zip.by_name("xl/worksheets/sheet1.xml").unwrap();
        std::io::Read::read_to_string(&mut part, &mut xml).unwrap();
        for value in ["abc_x000D_", "x_x000a_y", "_x005F_x0041_"] {
            let wanted = format!("<filter val=\"{value}\"/>");
            assert!(xml.contains(&wanted), "{wanted}: {xml}");
        }
        s = open(&bytes);
        check(&s);
        s.insert_rows(0, 6, 1).unwrap();
        s.set_cell_input(0, 2, 0, "other").unwrap();
        check(&s);
        filter(&mut s);
        check(&s);
    }
}
