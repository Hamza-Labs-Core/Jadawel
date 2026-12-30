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

#[test]
fn summary_measures_totals_refresh_and_history() {
    let mut e = report(
        "rows=2 values=3:sum,3:average,3:min,3:max,3:count,3:numbers",
        false,
    );
    for (i, n) in [90., 45., 30., 60., 2., 2.].into_iter().enumerate() {
        assert_eq!(value(&e, 2, 1 + i as u32), CellValue::Number(n));
    }
    assert_eq!(value(&e, 4, 2), CellValue::Number(100. / 3.));
    assert!(e.undo());
    assert_eq!(e.workbook().sheets.len(), 1);
    assert!(e.redo());
    e.set_cell_input(0, 1, 2, "15").unwrap();
    let start = MergedRange::clamped(0, 0, 0, 0);
    e.create_pivot(1, start, "refresh", false).unwrap();
    assert_eq!(value(&e, 2, 1), CellValue::Number(75.));
    assert!(e.undo());
    assert_eq!(value(&e, 2, 1), CellValue::Number(90.));
    assert!(e.redo());
    e.create_pivot(1, start, "edit rows=2 values=4 filter=2:West", false)
        .unwrap();
    assert_eq!(value(&e, 2, 1), CellValue::Number(2.));
    assert!(e.workbook().sheets[1].get_cell(4, 2).is_none());
}

#[test]
fn summary_refuses_collisions_and_modified_results() {
    let mut e = sales();
    let range = MergedRange::clamped(0, 0, 3, 3);
    e.set_cell_input(0, 3, 6, "keep").unwrap();
    let rev = e.revision();
    assert!(e
        .create_pivot(0, range, "rows=2 values=3 at=F1", false)
        .is_err());
    assert_eq!(e.revision(), rev);
    e.create_pivot(0, range, "rows=2 values=3 at=H1", false)
        .unwrap();
    e.set_cell_input(0, 2, 8, "keep").unwrap();
    assert!(e
        .create_pivot(0, MergedRange::clamped(0, 7, 0, 7), "refresh", false)
        .is_err());
    assert_eq!(
        e.workbook().sheets[0].get_cell(2, 8).unwrap().value,
        CellValue::text("keep")
    );
}

#[test]
fn native_parts_and_cached_values_survive_reopen() {
    let e = report("rows=2 columns=1 values=3", true);
    let bytes = write_xlsx(e.workbook()).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    for path in [
        "xl/pivotCache/pivotCacheDefinition1.xml",
        "xl/pivotCache/pivotCacheRecords1.xml",
        "xl/pivotTables/pivotTable1.xml",
    ] {
        assert!(archive.by_name(path).is_ok(), "{path}");
    }
    for (file, bytes) in [
        ("summary.xlsx", bytes.clone()),
        (
            "summary.ods",
            jadawel_core::write_ods(e.workbook()).unwrap(),
        ),
    ] {
        let reopened = EditSession::open(&bytes, Some(file), &SecurityLimits::default()).unwrap();
        assert_eq!(value(&reopened, 4, 4), CellValue::Number(100.));
    }
}

/// An ODS file has the numbers of a report and not the report itself. This also goes for one
/// that was made here, which no opened file told about.
#[test]
fn a_new_report_is_named_before_it_is_lost_in_an_open_document() {
    use jadawel_core::losses::{losses_on_save, ods_omissions, LossKind};
    let lost = |e: &EditSession| ods_omissions(e.workbook()).contains(&LossKind::PivotTables);
    assert!(!lost(&sales()));
    let mut e = report("rows=2 values=3", false);
    assert!(lost(&e));
    // An Excel file keeps it.
    assert!(losses_on_save(e.workbook()).is_empty());
    let xlsx = write_xlsx(e.workbook()).unwrap();
    let again = EditSession::open(&xlsx, Some("a.xlsx"), &SecurityLimits::default()).unwrap();
    assert!(lost(&again));
    // Nothing is left to lose in the file itself, or without the report.
    let ods = jadawel_core::write_ods(e.workbook()).unwrap();
    let ods = EditSession::open(&ods, Some("a.ods"), &SecurityLimits::default()).unwrap();
    assert!(!lost(&ods));
    assert!(e.undo());
    assert!(!lost(&e));
}

#[test]
fn hundred_thousand_records_group_without_detail_formulas() {
    use jadawel_core::{Cell, Sheet, SourceFormat, Workbook};
    let mut wb = Workbook::new("Sales", SourceFormat::Xlsx);
    let mut sheet = Sheet::new("Sales");
    for (c, name) in ["Group", "Amount"].into_iter().enumerate() {
        sheet.set_cell(
            0,
            c as u32,
            Cell {
                value: CellValue::text(name),
                ..Cell::default()
            },
        );
    }
    for r in 1..=100_000 {
        for (c, n) in [(0, f64::from(r % 10)), (1, 1.)] {
            sheet.set_cell(
                r,
                c,
                Cell {
                    value: CellValue::Number(n),
                    ..Cell::default()
                },
            );
        }
    }
    wb.sheets.push(sheet);
    let mut e = EditSession::from_workbook(wb);
    e.create_pivot(
        0,
        MergedRange::clamped(0, 0, 100_000, 1),
        "rows=1 values=2",
        false,
    )
    .unwrap();
    assert_eq!(value(&e, 12, 1), CellValue::Number(100_000.));
    assert!(e.workbook().sheets[1].cells.len() < 30);
}

mod package;

#[test]
fn imported_report_item_selection_edit_refresh_and_opaque_parts() {
    let e = report("rows=1 values=3 filter=2:East", false);
    let table = "xl/pivotTables/pivotTable1.xml";
    let cache = "xl/pivotCache/pivotCacheDefinition1.xml";
    let records = "xl/pivotCache/pivotCacheRecords1.xml";
    let original = write_xlsx(e.workbook()).unwrap();
    let file = package::Package::read_all(&original)
        .after(table, "<pivotTableDefinition ", r#"showDrill="0" "#)
        .after(cache, "<pivotCacheDefinition ", r#"createdVersion="6" "#);
    assert!(file.text(table).contains(r#"<pageField fld="1""#));
    assert!(file.text(table).contains(r#"<item x="1" h="1""#));
    let open = |bytes: &[u8]| {
        EditSession::open(bytes, Some("native.xlsx"), &SecurityLimits::default()).unwrap()
    };
    let mut e = open(&file.bytes());
    let cell = MergedRange::clamped(1, 0, 1, 0);
    assert_eq!(
        e.pivot_layout(1, 1, 0).unwrap().2,
        "rows=1 values=3:sum filter=2:East"
    );
    e.set_cell_input(0, 1, 2, "41").unwrap();
    e.create_pivot(1, cell, "refresh", false).unwrap();
    assert_eq!(value(&e, 2, 1), CellValue::Number(41.));
    e.create_pivot(1, cell, "edit rows=1 values=3:max filter=2:West", false)
        .unwrap();
    assert_eq!(value(&e, 2, 1), CellValue::Number(10.));
    let saved = write_xlsx(e.workbook()).unwrap();
    let out = package::Package::read_all(&saved);
    assert!(out.text(table).contains(r#"showDrill="0""#));
    assert!(out.text(cache).contains(r#"createdVersion="6""#));
    assert!(out.text(records).contains(r#"<n v="41""#));
    assert_eq!(
        open(&saved).pivot_layout(1, 1, 0).unwrap().2,
        "rows=1 values=3:max filter=2:West"
    );
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pivot-filter.xlsx"), original).unwrap();
        std::fs::write(dir.join("pivot-edited.xlsx"), saved).unwrap();
    }
}

#[test]
fn new_filtered_pivot_in_imported_package_uses_distinct_parts() {
    let bytes = write_xlsx(report("rows=2 values=3", false).workbook()).unwrap();
    let open = |data: &[u8]| {
        EditSession::open(data, Some("reports.xlsx"), &SecurityLimits::default()).unwrap()
    };
    let mut session = open(&bytes);
    session
        .create_pivot(
            0,
            MergedRange::clamped(0, 0, 3, 3),
            "rows=1 values=4:average filter=2:West",
            false,
        )
        .unwrap();
    let saved = write_xlsx(session.workbook()).unwrap();
    let reopened = open(&saved);
    assert_eq!(
        reopened.pivot_layout(1, 1, 0).unwrap().2,
        "rows=2 values=3:sum"
    );
    assert_eq!(
        reopened.pivot_layout(2, 1, 0).unwrap().2,
        "rows=1 values=4:average filter=2:West"
    );
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pivot-multiple.xlsx"), saved).unwrap();
    }
}
