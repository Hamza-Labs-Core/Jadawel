// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{edit::cleanup::*, model::MergedRange, write_xlsx, EditSession, SecurityLimits};
fn range(r: u32, c: u32) -> MergedRange {
    MergedRange::clamped(0, 0, r, c)
}
fn read(s: &EditSession, r: u32, c: u32) -> String {
    s.workbook().sheets[0]
        .get_cell(r, c)
        .map(|x| x.value.to_plain_string())
        .unwrap_or_default()
}
#[test]
fn compact_first_rows_and_count_without_headers() {
    let mut s = EditSession::new_blank(true);
    for (i, name) in ["Name", "عَـلي", "علي", "هند"].iter().enumerate() {
        s.set_cell_input(0, i as u32, 0, name).unwrap();
        s.set_cell_input(0, i as u32, 1, &i.to_string()).unwrap();
    }
    assert_eq!(
        s.remove_duplicates(0, range(3, 1), &[0], true, false)
            .unwrap(),
        (0, 3)
    );
    assert_eq!(
        s.remove_duplicates(0, range(3, 1), &[0], true, true)
            .unwrap(),
        (1, 2)
    );
    assert_eq!(read(&s, 2, 1), "3");
    assert_eq!(read(&s, 3, 0), "");
    assert!(s.undo());
    assert_eq!(read(&s, 2, 0), "علي");
    assert!(s.redo());
    assert_eq!(read(&s, 1, 0), "عَـلي");
    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened =
        EditSession::open(&bytes, Some("unique.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(read(&reopened, 2, 0), "هند");
    assert_eq!(read(&reopened, 3, 1), "");
}
#[test]
fn split_both_directions_and_reopen() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        let raw = r#"007،،"أ،ب"،x،31/12/2025"#;
        s.set_cell_input(0, 0, 0, raw).unwrap();
        s.set_cell_input(0, 0, 1, "old").unwrap();
        let split = Split::Delimited('،', true, Some('"'));
        let types = [Kind::Text, Kind::General, Kind::Skip, Kind::Dmy];
        assert!(!s
            .split_columns(0, range(0, 0), &split, &types, false)
            .unwrap());
        assert_eq!(read(&s, 0, 1), "old");
        assert!(s
            .split_columns(0, range(0, 0), &split, &types, true)
            .unwrap());
        assert!(s.undo());
        assert_eq!(read(&s, 0, 0), raw);
        assert!(s.redo());
        let bytes = write_xlsx(s.workbook()).unwrap();
        let s = EditSession::open(&bytes, Some("data.xlsx"), &SecurityLimits::default()).unwrap();
        assert_eq!(read(&s, 0, 0), "007");
        assert_eq!(read(&s, 0, 1), "أ،ب");
        assert_eq!(read(&s, 0, 2), "46022");
    }
    assert_eq!(
        Split::Fixed(vec![2, 4]).fields("أب1234"),
        ["أب", "12", "34"]
    );
}
#[test]
fn flash_examples() {
    for (a, b, example, want) in [
        ("Ada Lane", "John Doe", "ADA", "JOHN"),
        ("علي زيد", "هند عمر", "زيد", "عمر"),
        ("X-123", "Y-456", "ID:123", "ID:456"),
        ("2024-12-31", "2025-11-30", "31/12/2024", "30/11/2025"),
    ] {
        let mut s = EditSession::new_blank(false);
        for (r, v) in [a, b].iter().enumerate() {
            s.set_cell_input(0, r as u32, 0, v).unwrap();
        }
        s.set_cell_input(0, 0, 1, &format!("'{example}")).unwrap();
        s.flash_fill(0, MergedRange::clamped(0, 1, 0, 1)).unwrap();
        assert_eq!(read(&s, 1, 1), want);
        assert!(s.undo());
        assert_eq!(read(&s, 1, 1), "");
        assert!(s.redo());
    }
}

#[test]
fn multi_example_join_and_no_overwrite() {
    let mut s = EditSession::new_blank(false);
    for (r, (first, last)) in [("Ada", "Lane"), ("John", "Doe"), ("هند", "عمر")]
        .into_iter()
        .enumerate()
    {
        s.set_cell_input(0, r as u32, 0, first).unwrap();
        s.set_cell_input(0, r as u32, 1, last).unwrap();
    }
    s.set_cell_input(0, 0, 2, "<Lane, Ada>").unwrap();
    s.set_cell_input(0, 1, 2, "<Doe, John>").unwrap();
    let target = MergedRange::clamped(0, 2, 2, 2);
    assert_eq!(s.flash_fill(0, target).unwrap(), 1);
    assert_eq!(read(&s, 2, 2), "<عمر, هند>");
    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened =
        EditSession::open(&bytes, Some("data.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(read(&reopened, 2, 2), "<عمر, هند>");
    assert!(s.undo());
    assert_eq!(read(&s, 1, 2), "<Doe, John>");
    s.set_cell_input(0, 1, 2, "different").unwrap();
    assert!(s.flash_fill(0, target).is_err());
    assert_eq!(read(&s, 2, 2), "");
}

#[test]
fn general_converts_short_padded_integers_only_during_split() {
    use jadawel_core::CellValue;
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 1, 0, "007").unwrap();
    s.set_cell_input(0, 0, 0, "007|007|-003|0001234567890123")
        .unwrap();
    s.split_columns(
        0,
        range(0, 0),
        &Split::Delimited('|', false, None),
        &[Kind::General, Kind::Text, Kind::General, Kind::General],
        false,
    )
    .unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let reopened =
        EditSession::open(&bytes, Some("codes.xlsx"), &SecurityLimits::default()).unwrap();
    for book in [&s, &reopened] {
        let sheet = &book.workbook().sheets[0];
        let value = |r, c| &sheet.get_cell(r, c).unwrap().value;
        assert_eq!(value(0, 0), &CellValue::Number(7.0));
        assert_eq!(value(0, 1), &CellValue::text("007"));
        assert_eq!(value(0, 2), &CellValue::Number(-3.0));
        assert_eq!(value(0, 3), &CellValue::text("0001234567890123"));
        assert_eq!(value(1, 0), &CellValue::text("007"));
    }
}

#[test]
fn separators_and_fixed_width_conversions() {
    for ch in [',', ';', '،', '؛', ' ', '\t', '|'] {
        let raw = format!("a{ch}\"b{ch}c\"\"d\"{ch}");
        assert_eq!(
            Split::Delimited(ch, false, Some('"')).fields(&raw),
            vec!["a".to_owned(), format!("b{ch}c\"d"), String::new()]
        );
    }
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "00712/31/20252025-12-31=1+2")
        .unwrap();
    s.split_columns(
        0,
        range(0, 0),
        &Split::Fixed(vec![3, 13, 23]),
        &[Kind::General, Kind::Mdy, Kind::Ymd, Kind::Text],
        false,
    )
    .unwrap();
    assert_eq!(read(&s, 0, 0), "7");
    assert_eq!(read(&s, 0, 1), "46022");
    assert_eq!(read(&s, 0, 2), "46022");
    assert_eq!(read(&s, 0, 3), "=1+2");
    assert!(s.workbook().sheets[0]
        .get_cell(0, 3)
        .unwrap()
        .formula
        .is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn protection_refuses_all_three_edits_atomically() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "abc,123").unwrap();
    s.set_cell_input(0, 1, 0, "abc,123").unwrap();
    s.set_cell_input(0, 0, 1, "123").unwrap();
    s.protect_sheet(0, &[], "").unwrap();
    let rev = s.revision();
    assert!(s
        .remove_duplicates(0, range(1, 0), &[0], false, false)
        .is_err());
    assert!(s.flash_fill(0, MergedRange::clamped(0, 1, 1, 1)).is_err());
    assert!(s
        .split_columns(
            0,
            range(1, 0),
            &Split::Delimited(',', false, None),
            &[],
            true
        )
        .is_err());
    assert_eq!(s.revision(), rev);
    assert_eq!(read(&s, 1, 0), "abc,123");
}

#[test]
fn flash_from_cell_after_example() {
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "dept-A42-L").unwrap();
    s.set_cell_input(0, 1, 0, "dept-B31-M").unwrap();
    s.set_cell_input(0, 0, 1, "A42").unwrap();
    s.flash_fill(0, MergedRange::clamped(1, 1, 1, 1)).unwrap();
    assert_eq!(read(&s, 1, 1), "B31");
}
