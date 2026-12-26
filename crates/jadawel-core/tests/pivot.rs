// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{model::MergedRange, write_xlsx, CellValue, EditSession, SecurityLimits};

fn sales() -> EditSession {
    let mut e = EditSession::new_blank(false);
    for (r, row) in [
        ["Date", "Region", "Sales", "Cost"],
        ["45292", "East", "30", "10"],
        ["45293", "West", "10", "2"],
        ["45323", "East", "60", "20"],
    ]
    .iter()
    .enumerate()
    {
        for (c, v) in row.iter().enumerate() {
            e.set_cell_input(0, r as u32, c as u32, v).unwrap();
        }
    }
    e
}
fn report(spec: &str, rtl: bool) -> EditSession {
    let mut e = sales();
    e.create_pivot(0, MergedRange::clamped(0, 0, 3, 3), spec, rtl)
        .unwrap();
    e
}
fn value(e: &EditSession, r: u32, c: u32) -> CellValue {
    e.workbook().sheets[1].get_cell(r, c).unwrap().value.clone()
}
#[test]
fn periods_bins_and_order() {
    for (group, label) in [
        ("month", "2024-01"),
        ("year", "2024"),
        ("quarter", "2024-Q1"),
        ("day", "2024-01-01"),
        ("month desc", "2024-02"),
    ] {
        let e = report(&format!("1 3 {group}"), false);
        assert_eq!(value(&e, 3, 0), CellValue::text(label));
    }
    let e = report("1 3 hijri", true);
    assert!(e.workbook().sheets[1].right_to_left);
    assert!(value(&e, 3, 0).to_plain_string().contains("جمادى"));
    let e = report("3 4 bin=20", false);
    assert_eq!(value(&e, 3, 1), CellValue::Number(2.));
}
#[test]
fn percentages_difference_running_and_custom_measure() {
    for (mode, n) in [("grand", 0.3), ("row", 0.75), ("column", 1. / 3.)] {
        let e = report(&format!("1 3 month columns=2 {mode}"), false);
        assert_eq!(value(&e, 3, 1), CellValue::Number(n));
    }
    for (mode, n) in [("difference", 20.), ("running", 100.), ("sum", 60.)] {
        let e = report(&format!("1 3 month {mode}"), false);
        assert_eq!(value(&e, 4, 1), CellValue::Number(n));
    }
    assert_eq!(
        value(&report("1 3-4 month", false), 3, 1),
        CellValue::Number(28.)
    );
}
#[test]
fn live_filters_chart_and_details_survive_excel_round_trip() {
    let mut e = report("1 3 month slicer=2 timeline=1 chart", false);
    assert_eq!(e.entry_list(1, 0, 1).unwrap().items.len(), 2);
    e.set_cell_input(1, 0, 1, "East").unwrap();
    assert_eq!(value(&e, 3, 1), CellValue::Number(30.));
    let bytes = write_xlsx(e.workbook()).unwrap();
    let mut e = EditSession::open(&bytes, Some("pivot.xlsx"), &SecurityLimits::default()).unwrap();
    e.set_cell_input(1, 0, 3, "45293").unwrap();
    assert_eq!(value(&e, 3, 1), CellValue::Number(0.));
    assert_eq!(value(&e, 4, 1), CellValue::Number(60.));
    let book = e.workbook();
    let s = &book.sheets[1];
    assert_eq!(s.charts[0].resolved(book, s).series[0].cached_values[0], 0.);
    let i = e.pivot_details(1, 4, 1).unwrap();
    assert_eq!(
        e.workbook().sheets[i].get_cell(1, 2).unwrap().value,
        CellValue::Number(60.)
    );
}

#[test]
fn nested_layouts_and_atomic_undo() {
    let compact = report("1 3 month then=2 compact", false);
    assert_eq!(value(&compact, 3, 0), CellValue::text("2024-01 / East"));
    let outline = report("1 3 month then=2 outline", false);
    assert_eq!(value(&outline, 4, 0), CellValue::text(""));
    let mut tabular = report("1 3 month then=2 tabular accent chart", false);
    assert_eq!(value(&tabular, 4, 0), CellValue::text("2024-01"));
    assert_eq!(value(&tabular, 4, 1), CellValue::text("West"));
    assert!(tabular.undo());
    assert_eq!(tabular.workbook().sheets.len(), 1);
}

#[test]
fn invalid_fields_and_zero_width_bins_leave_no_report() {
    let mut e = sales();
    for spec in ["1 3 bin=0", "0 3", "1 3-9", "1 3 columns=5", "1 3 bin=NaN"] {
        assert!(e
            .create_pivot(0, MergedRange::clamped(0, 0, 3, 3), spec, false)
            .is_err());
    }
    assert_eq!(e.workbook().sheets.len(), 1);
}
