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

const RANGE: MergedRange = MergedRange {
    start_row: 0,
    start_col: 0,
    end_row: 3,
    end_col: 3,
};

/// The numbers of a report, row by row. An empty cell is `None`.
fn numbers(e: &EditSession) -> Vec<Vec<Option<f64>>> {
    let sheet = &e.workbook().sheets[1];
    let last = sheet.cells.keys().map(|at| at.0).max().unwrap();
    let end = sheet.cells.keys().map(|at| at.1).max().unwrap();
    let number = |r: u32, c: u32| match &sheet.get_cell(r, c)?.value {
        CellValue::Number(n) => Some((n * 1e9).round() / 1e9),
        CellValue::Empty => None,
        other => panic!("{other:?} in {r},{c}"),
    };
    (2..=last)
        .map(|r| (1..=end).map(|c| number(r, c)).collect())
        .collect()
}

fn near(rows: &[&[Option<f64>]]) -> Vec<Vec<Option<f64>>> {
    let round = |n: &Option<f64>| n.map(|n| (n * 1e9).round() / 1e9);
    rows.iter()
        .map(|row| row.iter().map(round).collect())
        .collect()
}

fn reopened(e: &EditSession) -> EditSession {
    let bytes = write_xlsx(e.workbook()).unwrap();
    EditSession::open(&bytes, Some("shown.xlsx"), &SecurityLimits::default()).unwrap()
}

/// East sold 30 and 60 on two days, and West sold 10 on the day between them.
#[test]
fn shares_of_totals_and_parents() {
    let of = |n: f64| Some(n);
    let third = 1. / 3.;
    let spec = |mode: &str| format!("rows=2 columns=1 values=3:sum:{mode}");
    for (mode, rows) in [
        (
            "percentOfTotal",
            near(&[
                &[of(0.3), of(0.), of(0.6), of(0.9)],
                &[of(0.), of(0.1), of(0.), of(0.1)],
                &[of(0.3), of(0.1), of(0.6), of(1.)],
            ]),
        ),
        (
            "percentOfRow",
            near(&[
                &[of(third), of(0.), of(2. * third), of(1.)],
                &[of(0.), of(1.), of(0.), of(1.)],
                &[of(0.3), of(0.1), of(0.6), of(1.)],
            ]),
        ),
        (
            "percentOfCol",
            near(&[
                &[of(1.), of(0.), of(1.), of(0.9)],
                &[of(0.), of(1.), of(0.), of(0.1)],
                &[of(1.), of(1.), of(1.), of(1.)],
            ]),
        ),
        (
            "index",
            near(&[
                &[of(10. / 9.), None, of(10. / 9.), of(1.)],
                &[None, of(10.), None, of(1.)],
                &[of(1.), of(1.), of(1.), of(1.)],
            ]),
        ),
    ] {
        let e = report(&spec(mode), false);
        assert_eq!(numbers(&e), rows, "{mode}");
        assert_eq!(numbers(&reopened(&e)), rows, "{mode} after a save");
    }
    // East with its two days, West with its one, and all.
    let parts = [third, 2. * third, 0.9, 1., 0.1, 1.];
    let down: Vec<_> = parts.iter().map(|n| vec![*n]).collect();
    let as_numbers = |e: &EditSession| -> Vec<Vec<f64>> {
        let rows = numbers(e).into_iter();
        rows.map(|row| row.into_iter().flatten().collect())
            .collect()
    };
    let same = |a: Vec<Vec<f64>>, b: Vec<Vec<f64>>| {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().flatten().zip(b.iter().flatten()) {
            assert!((a - b).abs() < 1e-8, "{a} is not {b}");
        }
    };
    let e = report("rows=2,1 values=3:sum:percentOfParentRow", false);
    same(as_numbers(&e), down);
    let e = report("columns=2,1 values=3:sum:percentOfParentCol", false);
    same(as_numbers(&e), vec![parts.to_vec()]);
    let e = report("rows=2,1 values=3:sum:percentOfParent:2", false);
    let rows = numbers(&e);
    let parent: Vec<_> = rows.iter().map(|row| row[0]).collect();
    let expected = near(&[&[of(third), of(2. * third), of(1.), of(1.), of(1.), None]]);
    assert_eq!(parent, expected[0]);
}

#[test]
fn differences_running_totals_and_ranks_go_along_a_field() {
    let of = |n: f64| Some(n);
    for (mode, expected) in [
        ("diffFrom", [None, of(-20.), of(50.), None]),
        ("difference:1:(previous)", [None, of(-20.), of(50.), None]),
        ("difference:1:(next)", [of(20.), of(-50.), None, None]),
        ("difference:1:45293", [of(20.), None, of(50.), None]),
        ("percentDiffFrom", [None, of(-2. / 3.), of(5.), None]),
        ("percent:1:45292", [of(1.), of(1. / 3.), of(2.), None]),
        ("runTotal", [of(30.), of(40.), of(100.), None]),
        ("percentOfRunTotal", [of(0.3), of(0.4), of(1.), None]),
        ("rankAscending", [of(2.), of(1.), of(3.), None]),
        ("rankDescending", [of(2.), of(3.), of(1.), None]),
    ] {
        let e = report(&format!("rows=1 values=3:sum:{mode}"), false);
        let rows = numbers(&e);
        let found: Vec<_> = rows.iter().map(|row| row[0]).collect();
        assert_eq!(found, near(&[&expected])[0], "{mode}");
        // The same along the columns.
        let e = report(&format!("columns=1 values=3:sum:{mode}"), false);
        let mut row = numbers(&e).remove(0);
        row.resize(4, None);
        assert_eq!(row, near(&[&expected])[0], "{mode} in columns");
    }
    // Two of the same value have one rank, and the next one is not left out.
    let mut e = sales();
    e.set_cell_input(0, 2, 2, "30").unwrap();
    e.create_pivot(0, RANGE, "rows=1 values=3:sum:rankAscending", false)
        .unwrap();
    let ranks: Vec<_> = numbers(&e).iter().map(|row| row[0]).collect();
    assert_eq!(ranks, [of(1.), of(1.), of(2.), None]);
}

#[test]
fn comparisons_name_what_is_missing() {
    let error = |e: &EditSession, r, c| match value(e, r, c) {
        CellValue::Error(error) => error.as_str().to_owned(),
        other => panic!("{other:?}"),
    };
    let e = report("rows=2 columns=1 values=3:sum:difference:2:East", false);
    let west: Vec<_> = (1..=4).map(|c| value(&e, 3, c)).collect();
    let expected = [-30., 10., -60., -80.].map(CellValue::Number);
    assert_eq!(west, expected);
    let e = report("rows=2 columns=1 values=3:sum:percent:2:East", false);
    assert_eq!(value(&e, 3, 1), CellValue::Number(0.));
    assert_eq!(error(&e, 3, 2), "#NULL!");
    // An item that is not there, and a field that is not in the report.
    let e = report("rows=2 values=3:sum:difference:2:North", false);
    assert_eq!(error(&e, 2, 1), "#N/A");
    let e = report("rows=1 values=3:sum:difference:2:East", false);
    assert_eq!(error(&e, 2, 1), "#N/A");
    // Nothing can be a share of nothing.
    let mut e = sales();
    for row in 1..4 {
        e.set_cell_input(0, row, 2, "0").unwrap();
    }
    e.create_pivot(0, RANGE, "rows=2 values=3:sum:percentOfTotal", false)
        .unwrap();
    assert_eq!(error(&e, 2, 1), "#DIV/0!");
}

#[test]
fn every_summary_of_excel_is_worked_out() {
    let spec = "rows=2 values=3:product,3:stdDev,3:stdDevp,3:var,3:varp,3:countNums,3:average";
    let e = report(spec, false);
    let east = [1800., 450_f64.sqrt(), 15., 450., 225., 2., 45.];
    for (at, expected) in east.into_iter().enumerate() {
        let CellValue::Number(n) = value(&e, 2, 1 + at as u32) else {
            panic!("no number in {at}");
        };
        assert!((n - expected).abs() < 1e-9, "{at}: {n}");
    }
    // One value says nothing about others.
    assert!(matches!(value(&e, 3, 2), CellValue::Error(_)));
    assert_eq!(value(&e, 3, 3), CellValue::Number(0.));
    assert!(matches!(value(&e, 3, 4), CellValue::Error(_)));
    let again = reopened(&e);
    assert_eq!(
        again.pivot_layout(1, 1, 0).unwrap().2,
        spec.replace("countNums", "numbers")
    );
}

#[test]
fn ways_to_show_values_survive_a_save_an_edit_and_a_refresh() {
    let table = "xl/pivotTables/pivotTable1.xml";
    let cell = MergedRange::clamped(1, 0, 1, 0);
    // What is asked for, how the report says it, and what the file has.
    for (mode, own, xml) in [
        (
            "percentOfTotal",
            "percentOfTotal",
            r#"showDataAs="percentOfTotal""#,
        ),
        (
            "percentOfRow",
            "percentOfRow",
            r#"showDataAs="percentOfRow""#,
        ),
        (
            "percentOfCol",
            "percentOfCol",
            r#"showDataAs="percentOfCol""#,
        ),
        ("index", "index", r#"showDataAs="index""#),
        (
            "percentOfParentRow",
            "percentOfParentRow",
            r#"pivotShowAs="percentOfParentRow""#,
        ),
        (
            "percentOfParentCol",
            "percentOfParentCol",
            r#"pivotShowAs="percentOfParentCol""#,
        ),
        (
            "percentOfParent:2",
            "percentOfParent:2",
            r#"pivotShowAs="percentOfParent""#,
        ),
        (
            "diffFrom",
            "difference:2:(previous)",
            r#"showDataAs="difference""#,
        ),
        (
            "percentDiffFrom:2:(next)",
            "percentDiff:2:(next)",
            r#"showDataAs="percentDiff""#,
        ),
        (
            "percent:2:East",
            "percent:2:East",
            r#"showDataAs="percent""#,
        ),
        ("runTotal", "runTotal:2", r#"showDataAs="runTotal""#),
        (
            "percentOfRunTotal:2",
            "percentOfRunningTotal:2",
            r#"pivotShowAs="percentOfRunningTotal""#,
        ),
        (
            "rankAscending",
            "rankAscending:2",
            r#"pivotShowAs="rankAscending""#,
        ),
        (
            "rankDescending",
            "rankDescending:2",
            r#"pivotShowAs="rankDescending""#,
        ),
    ] {
        let e = report(&format!("rows=2 values=3:sum:{mode},4"), false);
        let bytes = write_xlsx(e.workbook()).unwrap();
        let file = package::Package::read_all(&bytes);
        assert!(file.text(table).contains(xml), "{mode}");
        // Only one of the two places in the file has it.
        let count = file.text(table).matches("howDataAs=").count()
            + file.text(table).matches("pivotShowAs=").count();
        assert_eq!(count, 1, "{mode}");
        let mut again = reopened(&e);
        let layout = format!("rows=2 values=3:sum:{own},4:sum");
        assert_eq!(again.pivot_layout(1, 1, 0).unwrap().2, layout);
        let before = again.workbook().sheets[1].clone();
        again.create_pivot(1, cell, "refresh", false).unwrap();
        for ((r, c), cell) in before.cells.iter() {
            let now = again.workbook().sheets[1].get_cell(*r, *c);
            assert_eq!(now.unwrap().value, cell.value, "{mode} in {r},{c}");
        }
        let edit = format!("edit rows=2 values=3:max:{own},4:sum");
        again.create_pivot(1, cell, &edit, false).unwrap();
        let saved = write_xlsx(again.workbook()).unwrap();
        let text = package::Package::read_all(&saved).text(table).to_owned();
        assert!(text.contains(xml), "{mode}");
        assert!(text.contains(r#"subtotal="max""#), "{mode}");
        // And back to the plain values.
        again
            .create_pivot(1, cell, "edit rows=2 values=3", false)
            .unwrap();
        assert_eq!(value(&again, 2, 1), CellValue::Number(90.));
        let plain = write_xlsx(again.workbook()).unwrap();
        let text = package::Package::read_all(&plain).text(table).to_owned();
        assert!(!text.contains("howDataAs=") && !text.contains("pivotShowAs"));
        if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let name = own.split(':').next().unwrap();
            std::fs::write(dir.join(format!("pivot-{name}.xlsx")), &bytes).unwrap();
            std::fs::write(dir.join(format!("pivot-{name}-edited.xlsx")), &saved).unwrap();
        }
    }
}

#[test]
fn headings_and_formats_say_how_values_are_shown() {
    let e = report(
        "rows=2 values=3,3:sum:percentOfTotal,3:sum:runTotal,3",
        false,
    );
    let headings: Vec<_> = (1..=4).map(|c| value(&e, 1, c).to_plain_string()).collect();
    assert_eq!(headings[0], "Sum Sales");
    assert_eq!(headings[1], "Sum Sales (% of Grand Total)");
    assert_eq!(headings[2], "Sum Sales (Running Total)");
    assert_eq!(headings[3], "Sum Sales 2");
    let book = e.workbook();
    let cell = book.sheets[1].get_cell(2, 2).unwrap();
    assert_eq!(book.format_code_for(cell.style_id), Some("0.00%"));
    let arabic = report("rows=2 values=3:sum:rankAscending", true);
    let heading = value(&arabic, 1, 1).to_plain_string();
    assert!(heading.contains("الترتيب"), "{heading}");
}

#[test]
fn a_way_that_does_not_fit_leaves_no_report() {
    let mut e = sales();
    for spec in [
        "rows=2 values=3:sum:sideways",
        "rows=2 values=3:sum:percentOfTotal:2",
        "rows=2 values=3:sum:runTotal:2:East",
        "rows=2 values=3:sum:runTotal:9",
        "rows=2 values=3:sum:difference:2:%4",
        // Nothing to go along.
        "values=3:sum:difference",
        "rows=2 values=3:median",
    ] {
        assert!(e.create_pivot(0, RANGE, spec, false).is_err(), "{spec}");
    }
    assert_eq!(e.workbook().sheets.len(), 1);
}

/// The colours of a pivot table cover its values also when it gets more rows.
#[test]
fn rules_of_a_pivot_table_follow_its_results() {
    let bytes = write_xlsx(report("rows=2 values=3", false).workbook()).unwrap();
    let rules = r#"<conditionalFormatting pivot="1" sqref="B3:B4"><cfRule type="cellIs" priority="2" operator="greaterThan"><formula>50</formula></cfRule></conditionalFormatting><conditionalFormatting sqref="B3:B4"><cfRule type="cellIs" priority="1" operator="lessThan"><formula>0</formula></cfRule></conditionalFormatting>"#;
    let sheet = "xl/worksheets/sheet2.xml";
    let file = package::Package::read_all(&bytes).after(sheet, "</sheetData>", rules);
    let mut e = EditSession::open(
        &file.bytes(),
        Some("rules.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let areas = |e: &EditSession| {
        let xml = write_xlsx(e.workbook()).unwrap();
        let text = package::Package::read_all(&xml).text(sheet).to_owned();
        let at = text.find(r#"pivot="1""#).expect("the rule is there");
        let start = text[..at].rfind('<').unwrap();
        let tag = &text[start..start + text[start..].find('>').unwrap()];
        let list = tag.split("sqref=\"").nth(1).unwrap();
        let other = text.matches(r#"sqref="B3:B4""#).count();
        (list.split('"').next().unwrap().to_owned(), other)
    };
    assert_eq!(areas(&e), ("B3:B4".to_owned(), 2));
    let cell = MergedRange::clamped(1, 0, 1, 0);
    e.create_pivot(1, cell, "refresh", false).unwrap();
    assert_eq!(areas(&e), ("B3:B4".to_owned(), 2));
    // Three days in the place of two regions. The rule of the sheet stays where it is.
    e.create_pivot(1, cell, "edit rows=1 values=3", false)
        .unwrap();
    assert_eq!(areas(&e), ("B3:B5".to_owned(), 1));
    assert!(e.undo());
    assert_eq!(areas(&e), ("B3:B4".to_owned(), 2));
    assert!(e.redo());
    assert_eq!(areas(&e), ("B3:B5".to_owned(), 1));
    e.create_pivot(1, cell, "edit rows=2 values=3 filter=2:West", false)
        .unwrap();
    assert_eq!(areas(&e).0, "B3");
}

/// The results in the first column of values, as text. A blank cell is empty.
fn column(e: &EditSession) -> Vec<String> {
    let sheet = &e.workbook().sheets[1];
    let last = sheet.cells.keys().map(|at| at.0).max().unwrap();
    let text = |r: u32| {
        let cell = sheet.get_cell(r, 1);
        cell.map_or_else(String::new, |cell| match &cell.value {
            CellValue::Error(error) => error.as_str().to_owned(),
            CellValue::Number(n) => format!("{}", (n * 100.).round() / 100.),
            other => other.to_plain_string(),
        })
    };
    (2..=last).map(text).collect()
}

/// The item that has no other one before or after it is not a share of itself.
#[test]
fn shares_of_a_neighbour_are_blank_at_the_ends() {
    let made = |second: &str, mode: &str| {
        let mut e = sales();
        e.set_cell_input(0, 2, 2, second).unwrap();
        let spec = format!("rows=1 values=3:sum:{mode}");
        e.create_pivot(0, RANGE, &spec, false).unwrap();
        assert_eq!(column(&reopened(&e)), column(&e), "{mode} after a save");
        column(&e)
    };
    // The days have 30, the value given here, and 60.
    for (second, mode, expected) in [
        ("10", "percent", ["", "0.33", "6", ""]),
        ("10", "percent:1:(next)", ["3", "0.17", "", ""]),
        ("10", "percentDiff:1:(next)", ["2", "-0.83", "", ""]),
        ("10", "percent:1:45293", ["3", "1", "6", ""]),
        ("0", "percent", ["", "0", "#DIV/0!", ""]),
        ("0", "percent:1:(next)", ["#DIV/0!", "0", "", ""]),
        // Nothing is no share of nothing, also of its own.
        (
            "0",
            "percent:1:45293",
            ["#DIV/0!", "#DIV/0!", "#DIV/0!", ""],
        ),
        ("=NA()", "percent", ["", "#N/A", "#N/A", ""]),
        ("=NA()", "percent:1:(next)", ["#N/A", "#N/A", "", ""]),
        ("=NA()", "percent:1:45293", ["#N/A", "#N/A", "#N/A", ""]),
        ("=NA()", "percent:1:45292", ["1", "#N/A", "2", ""]),
    ] {
        assert_eq!(made(second, mode), expected, "{second} as {mode}");
    }
}

/// No cell has a number that is too large, and no file can say it.
#[test]
fn results_that_are_too_large_are_errors() {
    let mut e = sales();
    for row in [1, 3] {
        e.set_cell_input(0, row, 2, "=10^200").unwrap();
    }
    let spec = "rows=2 values=3:product,3:var,3:stdDev,3:varp,3:stdDevp,3:max";
    e.create_pivot(0, RANGE, spec, false).unwrap();
    for e in [&e, &reopened(&e)] {
        let number = |r, c| matches!(value(e, r, c), CellValue::Number(n) if n.is_finite());
        let too_large = |r, c| match value(e, r, c) {
            CellValue::Error(error) => error.as_str() == "#NUM!",
            _ => false,
        };
        // Two of the same number: the product is too large, but they are not apart.
        assert!(too_large(2, 1), "{:?}", value(e, 2, 1));
        assert!((2..=6).all(|c| number(2, c)));
        assert_eq!(value(e, 3, 1), CellValue::Number(10.));
        // Together with a small one.
        assert!((1..=5).all(|c| too_large(4, c)));
        assert!(number(4, 6));
    }
}

const TABLE: &str = "xl/pivotTables/pivotTable1.xml";
const CACHE: &str = "xl/pivotCache/pivotCacheDefinition1.xml";
const HOME: MergedRange = MergedRange {
    start_row: 1,
    start_col: 0,
    end_row: 1,
    end_col: 0,
};

fn opened(file: &package::Package) -> EditSession {
    EditSession::open(
        &file.bytes(),
        Some("report.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap()
}

fn file_of(e: &EditSession) -> package::Package {
    package::Package::read_all(&write_xlsx(e.workbook()).unwrap())
}

/// Somebody put West before East by hand. A new file only lists the items of a field if
/// something needs them, such as a comparison with one.
fn by_hand(fields: &str) -> EditSession {
    let spec = format!("{fields} values=3:sum:difference:2:East");
    let file = file_of(&report(&spec, false));
    let usual = r#"<item x="0" h="0"/><item x="1" h="0"/>"#;
    let turned = r#"<item x="1" h="0"/><item x="0" h="0"/>"#;
    let file = file
        .replace(TABLE, usual, turned)
        .replace(TABLE, r#" sortType="ascending""#, "");
    opened(&file)
}

#[test]
fn items_keep_the_order_that_they_have_in_a_file() {
    let names = |e: &EditSession| -> Vec<String> {
        let name = |r| value(e, r, 0).to_plain_string();
        (2..5).map(name).collect()
    };
    let mut e = by_hand("rows=2");
    e.create_pivot(1, HOME, "edit rows=2 values=3", false)
        .unwrap();
    assert_eq!(names(&e)[..2], ["West", "East"]);
    assert_eq!(column(&e), ["10", "90", "100"]);
    for (mode, expected) in [
        ("difference:2:(previous)", ["", "80", ""]),
        ("difference:2:(next)", ["-80", "", ""]),
        ("runTotal:2", ["10", "100", ""]),
        ("difference:2:West", ["", "80", ""]),
    ] {
        let edit = format!("edit rows=2 values=3:sum:{mode}");
        e.create_pivot(1, HOME, &edit, false).unwrap();
        assert_eq!(column(&e), expected, "{mode}");
        let mut again = reopened(&e);
        again.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(column(&again), expected, "{mode} after a save");
    }
    // The file says which item others are compared with by its place in this order.
    let text = file_of(&e).text(TABLE).to_owned();
    assert!(text.contains(r#"baseItem="0""#), "{text}");

    // An item that the file does not know comes last, although it would be first.
    e.set_cell_input(0, 1, 1, "Aden").unwrap();
    e.create_pivot(1, HOME, "edit rows=2 values=3", false)
        .unwrap();
    assert_eq!(names(&e), ["West", "East", "Aden"]);
    assert_eq!(column(&e), ["10", "60", "30", "100"]);
    // The file gets it too, so it has the same place there.
    let list =
        r#"<items count="3"><item x="1" h="0"/><item x="0" h="0"/><item x="2" h="0"/></items>"#;
    for step in ["edit rows=2 values=3", "refresh"] {
        e.create_pivot(1, HOME, step, false).unwrap();
        let file = file_of(&e);
        assert!(file.text(TABLE).contains(list), "{}", file.text(TABLE));
        assert!(file.text(CACHE).contains(r#"<s v="Aden"/>"#));
        let mut again = opened(&file);
        again.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(names(&again), ["West", "East", "Aden"]);
        assert_eq!(column(&again), ["10", "60", "30", "100"]);
    }
    // Others can be compared with it.
    let edit = "edit rows=2 values=3:sum:difference:2:Aden";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(column(&e), ["-20", "30", "", ""]);
    let text = file_of(&e).text(TABLE).to_owned();
    assert!(text.contains(list), "{text}");
    assert!(text.contains(r#"baseItem="2""#), "{text}");
    let mut again = reopened(&e);
    again.create_pivot(1, HOME, "refresh", false).unwrap();
    assert_eq!(names(&again), ["West", "East", "Aden"]);
    assert_eq!(column(&again), ["-20", "30", "", ""]);

    // The same along the columns.
    let mut e = by_hand("columns=2");
    e.create_pivot(1, HOME, "edit columns=2 values=3", false)
        .unwrap();
    let row: Vec<_> = (1..=3).map(|c| value(&e, 2, c)).collect();
    assert_eq!(row, [10., 90., 100.].map(CellValue::Number));

    // Items without an order of their own are sorted, also new ones.
    let mut e = reopened(&report("rows=2 values=3", false));
    e.set_cell_input(0, 1, 1, "Aden").unwrap();
    e.create_pivot(1, HOME, "refresh", false).unwrap();
    assert_eq!(names(&e), ["Aden", "East", "West"]);
}

/// A change of how values are shown leaves the rest of the data field as it is.
#[test]
fn data_fields_keep_what_is_not_changed() {
    let other = r#"<ext uri="{00000000-1111-2222-3333-444444444444}"><o:more xmlns:o="urn:other" kept="yes"/></ext>"#;
    let file = file_of(&report("rows=2 values=3:sum:percentOfTotal", false));
    let text = file.text(TABLE);
    let start = text.find("<dataField ").unwrap();
    let old = text[start..start + text[start..].find("</dataFields>").unwrap()].to_owned();
    assert!(old.contains(r#"numFmtId="10""#), "{old}");
    let head = old.split('>').next().unwrap().trim_end_matches('/');
    let head = head.replace(r#"numFmtId="10""#, r#"numFmtId="9""#);
    let new = format!("{head}><extLst>{other}</extLst></dataField>");
    let mut e = opened(&file.replace(TABLE, &old, &new));
    let newer = "{E15A36E0-9728-4e99-A89B-3F7291B0FE68}";
    for (mode, older, in_extension, format) in [
        (":percentOfRow", Some("percentOfRow"), None, Some("9")),
        (
            ":percentOfParentRow",
            None,
            Some("percentOfParentRow"),
            Some("9"),
        ),
        (":rankAscending:2", None, Some("rankAscending"), None),
        (":rankDescending:2", None, Some("rankDescending"), None),
        (":runTotal:2", Some("runTotal"), None, None),
        (":percentOfCol", Some("percentOfCol"), None, Some("10")),
        ("", None, None, None),
    ] {
        let edit = format!("edit rows=2 values=3:sum{mode}");
        e.create_pivot(1, HOME, &edit, false).unwrap();
        let text = file_of(&e).text(TABLE).to_owned();
        let doc = roxmltree::Document::parse(&text).unwrap();
        let mut fields = doc.descendants().filter(|n| n.has_tag_name("dataField"));
        let field = fields.find(|n| n.attribute("fld").is_some()).unwrap();
        assert_eq!(field.attribute("showDataAs"), older, "{mode}");
        assert_eq!(field.attribute("numFmtId"), format, "{mode}");
        let shown = field.descendants().find_map(|n| n.attribute("pivotShowAs"));
        assert_eq!(shown, in_extension, "{mode}");
        let count = usize::from(in_extension.is_some());
        assert_eq!(text.matches(newer).count(), count, "{mode}");
        assert_eq!(text.matches(other).count(), 1, "{mode}: {text}");
        assert_eq!(text.matches("<extLst>").count(), 1, "{mode}: {text}");
        e = reopened(&e);
    }
}

/// The area of each rule by the number that is its formula.
fn rule_areas<const N: usize>(e: &EditSession, rules: [u32; N]) -> [Option<String>; N] {
    let file = file_of(e);
    let text = file.text("xl/worksheets/sheet2.xml");
    rules.map(|rule| {
        let at = text.find(&format!("<formula>{rule}</formula>"))?;
        let start = text[..at].rfind("<conditionalFormatting ").unwrap();
        let area = text[start..at].split("sqref=\"").nth(1).unwrap();
        Some(area.split('"').next().unwrap().to_owned())
    })
}

/// Each kind of value has a column for each item, and one more in the grand totals.
#[test]
fn rules_know_which_values_and_totals_they_are_for() {
    let rules = [
        (71, "B3:B4 D3:D4 F3:F4"),
        (72, "I3:I4"),
        (73, "B3:G4"),
        (74, "B5:I5"),
    ];
    let xml: String = rules
        .iter()
        .map(|(rule, area)| {
            format!(
                r#"<conditionalFormatting pivot="1" sqref="{area}"><cfRule type="cellIs" priority="{rule}" operator="greaterThan"><formula>{rule}</formula></cfRule></conditionalFormatting>"#
            )
        })
        .collect();
    let file = file_of(&report("rows=2 columns=1 values=3,4", false));
    let mut e = opened(&file.after("xl/worksheets/sheet2.xml", "</sheetData>", &xml));
    let areas = |e: &EditSession| rule_areas(e, [71, 72, 73, 74]);
    let some = |areas: [&str; 4]| areas.map(|area| Some(area.to_owned()));
    let start = some(rules.map(|(_, area)| area));
    assert_eq!(areas(&e), start);
    e.create_pivot(1, HOME, "refresh", false).unwrap();
    assert_eq!(areas(&e), start);

    // One region with two days: the titles, four columns of values, and two of totals.
    let fewer = some(["B3 D3", "G3", "B3:E3", "B4:G4"]);
    let edit = "edit rows=2 columns=1 values=3,4 filter=2:East";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(areas(&e), fewer);
    assert!(e.undo());
    assert_eq!(areas(&e), start);
    assert!(e.redo());
    assert_eq!(areas(&e), fewer);

    // It grows again, also from a file, and with a third kind of value.
    let mut e = reopened(&e);
    assert_eq!(areas(&e), fewer);
    let edit = "edit rows=2 columns=1 values=3,4";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(areas(&e), start);
    let more = some(["B3:B4 E3:E4 H3:H4", "L3:L4", "B3:J4", "B5:M5"]);
    let edit = "edit rows=2 columns=1 values=3,4,3:max";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(areas(&e), more);
    assert!(e.undo());
    assert_eq!(areas(&e), start);
    assert!(e.redo());
    let mut e = reopened(&e);
    assert_eq!(areas(&e), more);

    // The values of the second rule are gone, and so is the rule.
    e.create_pivot(1, HOME, "edit rows=2 columns=1 values=3", false)
        .unwrap();
    let one = some(["B3:D4", "", "B3:D4", "B5:E5"]).map(|area| area.filter(|a| !a.is_empty()));
    assert_eq!(areas(&e), one);
    assert_eq!(areas(&reopened(&e)), one);
    assert!(e.undo());
    assert_eq!(areas(&e), more);
}

/// Without grand totals in the file there are none after a change either.
#[test]
fn grand_totals_that_are_off_stay_off() {
    let rule = r#"<conditionalFormatting pivot="1" sqref="B3:D4"><cfRule type="cellIs" priority="1" operator="greaterThan"><formula>71</formula></cfRule></conditionalFormatting>"#;
    let sheet = "xl/worksheets/sheet2.xml";
    let file = file_of(&report("rows=2 columns=1 values=3:sum:percentOfRow", false))
        .after(
            TABLE,
            "<pivotTableDefinition ",
            r#"rowGrandTotals="0" colGrandTotals="0" "#,
        )
        .replace(TABLE, r#"ref="A2:E5""#, r#"ref="A2:D4""#)
        .after(sheet, "</sheetData>", rule);
    let mut e = opened(&file);
    let place = |e: &EditSession| {
        let file = file_of(e);
        let text = file.text(TABLE);
        assert!(text.contains(r#"rowGrandTotals="0""#));
        let area = text.split(" ref=\"").nth(1).unwrap();
        area.split('"').next().unwrap().to_owned()
    };
    e.create_pivot(1, HOME, "refresh", false).unwrap();
    assert_eq!(place(&e), "A2:D4");
    // The totals still count for the shares.
    assert_eq!(value(&e, 2, 1), CellValue::Number(1. / 3.));
    assert_eq!(rule_areas(&e, [71]), [Some("B3:D4".to_owned())]);
    let edit = "edit rows=2 columns=1 values=3 filter=2:East";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(place(&e), "A2:C3");
    assert_eq!(rule_areas(&e, [71]), [Some("B3:C3".to_owned())]);
}

/// A caption and a total in the list of items are still there after it gets a new item.
#[test]
fn a_new_item_leaves_the_others_as_they_are() {
    let file = file_of(&by_hand("rows=2"));
    let east = r#"<item x="0" h="0"/>"#;
    let named = r#"<item n="Orient" sd="0" x="0" h="0"/><item t="default"/>"#;
    let mut e = opened(&file.replace(TABLE, east, named));
    e.set_cell_input(0, 1, 1, "Aden").unwrap();
    e.create_pivot(1, HOME, "edit rows=2 values=3", false)
        .unwrap();
    let text = file_of(&e).text(TABLE).to_owned();
    let list = r#"<items count="4"><item x="1" h="0"/><item n="Orient" sd="0" x="0" h="0"/><item x="2" h="0"/><item t="default"/></items>"#;
    assert!(text.contains(list), "{text}");
}

/// The dates in the list of a field are numbers in the cells, counted from 1900 or 1904.
#[test]
fn dates_keep_the_order_that_they_have_in_a_file() {
    for (is_1904, days) in [
        (false, ["2024-01-01", "2024-01-02", "2024-02-01"]),
        (true, ["2028-01-02", "2028-01-03", "2028-02-02"]),
    ] {
        let mut file = file_of(&report("rows=1 values=3:sum:difference:1:45292", false));
        for (day, date) in ["45292", "45293", "45323"].into_iter().zip(days) {
            let number = format!(r#"<n v="{day}"/>"#);
            let date = format!(r#"<d v="{date}T00:00:00"/>"#);
            file = file.replace(CACHE, &number, &date);
        }
        let usual = r#"<item x="0" h="0"/><item x="1" h="0"/><item x="2" h="0"/>"#;
        let turned = r#"<item x="2" h="0"/><item x="0" h="0"/><item x="1" h="0"/>"#;
        let mut file =
            file.replace(TABLE, usual, turned)
                .replace(TABLE, r#" sortType="ascending""#, "");
        if is_1904 {
            let book = "xl/workbook.xml";
            file = file.before(book, "<sheets>", r#"<workbookPr date1904="1"/>"#);
        }
        let days = |e: &EditSession| -> Vec<String> {
            let day = |r| value(e, r, 0).to_plain_string();
            (2..5).map(day).collect()
        };
        let mut e = opened(&file);
        assert_eq!(e.workbook().date_1904, is_1904);
        // The first item in the list is the last day now.
        let layout = e.pivot_layout(1, 1, 0).unwrap().2;
        assert_eq!(layout, "rows=1 values=3:sum:difference:1:45323");
        e.create_pivot(1, HOME, "edit rows=1 values=3", false)
            .unwrap();
        assert_eq!(days(&e), ["45323", "45292", "45293"], "1904: {is_1904}");
        // One more day is one more item, and those that are there are not added again.
        e.set_cell_input(0, 1, 0, "45300").unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(days(&e), ["45323", "45293", "45300"], "1904: {is_1904}");
        let file = file_of(&e);
        let text = file.text(CACHE);
        assert!(text.contains(r#"<sharedItems count="4">"#), "{text}");
        assert!(text.contains(r#"<n v="45300"/></sharedItems>"#), "{text}");
        assert!(file.text(TABLE).contains(r#"<items count="4">"#));
        let mut again = opened(&file);
        again.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(days(&again), ["45323", "45293", "45300"]);
    }
}

/// The field, the name and the mark of an extension of each data field in the file.
fn data_fields(e: &EditSession) -> Vec<[String; 3]> {
    let file = file_of(e);
    let doc = roxmltree::Document::parse(file.text(TABLE)).unwrap();
    let fields = doc.descendants().filter(|n| n.has_tag_name("dataField"));
    let fields = fields.filter(|n| n.attribute("fld").is_some());
    let own = |n: roxmltree::Node<'_, '_>, name: &str| {
        let value = n.attribute(name);
        value.unwrap_or_default().to_owned()
    };
    let mark = |n: roxmltree::Node<'_, '_>| {
        let marked = n.descendants().find(|n| n.has_attribute("mark"));
        marked.map_or_else(String::new, |n| own(n, "mark"))
    };
    fields
        .map(|n| [own(n, "fld"), own(n, "name"), mark(n)])
        .collect()
}

fn rule(number: u32, area: &str) -> String {
    format!(
        r#"<conditionalFormatting pivot="1" sqref="{area}"><cfRule type="cellIs" priority="{number}" operator="greaterThan"><formula>{number}</formula></cfRule></conditionalFormatting>"#
    )
}

/// Data fields with a name and an extension that somebody gave them.
fn marked(mut file: package::Package, names: &[(&str, &str)]) -> package::Package {
    for (name, own) in names {
        let text = file.text(TABLE);
        let at = text.find(&format!(r#"name="{name}""#)).unwrap();
        let from = text[..at].rfind("<dataField ").unwrap();
        let end = at + text[at..].find("/>").unwrap();
        let old = text[from..end + 2].to_owned();
        let head = text[from..end].replace(name, own);
        let new = format!(
            r#"{head}><extLst><ext uri="{{00000000-1111-2222-3333-444444444444}}"><o:more xmlns:o="urn:other" mark="{own}"/></ext></extLst></dataField>"#
        );
        file = file.replace(TABLE, &old, &new);
    }
    file
}

fn areas_of<const N: usize>(areas: [&str; N]) -> [Option<String>; N] {
    areas.map(|area| Some(area.to_owned()).filter(|area| !area.is_empty()))
}

/// The colours and the settings of a value go with it when others leave or change places.
#[test]
fn values_are_known_by_what_they_are() {
    const NUMBERS: [u32; 4] = [71, 72, 73, 74];
    let sheet = "xl/worksheets/sheet2.xml";
    let start = ["B3:B4 D3:D4 F3:F4", "I3:I4", "C3:C4 E3:E4 G3:G4", "B3:G4"];
    let rules = NUMBERS.iter().zip(start);
    let rules: String = rules.map(|(number, area)| rule(*number, area)).collect();
    let file = file_of(&report("rows=2 columns=1 values=3,4", false));
    let file = marked(file, &[("Sum Sales", "Income"), ("Sum Cost", "Spent")]);
    let file = file.after(sheet, "</sheetData>", &rules);
    let both = [["2", "Income", "Income"], ["3", "Spent", "Spent"]];
    let [income, spent] = both;
    for (edit, areas, fields) in [
        // The first one leaves, and the second one has all columns.
        (
            "edit rows=2 columns=1 values=4",
            ["", "E3:E4", "B3:D4", "B3:D4"],
            vec![spent],
        ),
        (
            "edit rows=2 columns=1 values=4,3",
            ["C3:C4 E3:E4 G3:G4", "H3:H4", "B3:B4 D3:D4 F3:F4", "B3:G4"],
            vec![spent, income],
        ),
        // A new one in front of both.
        (
            "edit rows=2 columns=1 values=3:max,3,4",
            ["C3:C4 F3:F4 I3:I4", "M3:M4", "D3:D4 G3:G4 J3:J4", "B3:J4"],
            vec![["2", "Max Sales", ""], income, spent],
        ),
    ] {
        let mut e = opened(&file);
        assert_eq!(rule_areas(&e, NUMBERS), areas_of(start));
        assert_eq!(data_fields(&e), both);
        e.create_pivot(1, HOME, edit, false).unwrap();
        for _ in 0..2 {
            assert_eq!(rule_areas(&e, NUMBERS), areas_of(areas), "{edit}");
            assert_eq!(data_fields(&e), fields, "{edit}");
            let again = reopened(&e);
            assert_eq!(rule_areas(&again, NUMBERS), areas_of(areas), "{edit}");
            assert_eq!(data_fields(&again), fields, "{edit}");
            assert!(e.undo());
            assert_eq!(rule_areas(&e, NUMBERS), areas_of(start), "{edit}");
            assert_eq!(data_fields(&e), both, "{edit}");
            assert!(e.redo());
        }
    }
    // There and back again, with a file between.
    let mut e = opened(&file);
    e.create_pivot(1, HOME, "edit rows=2 columns=1 values=4,3", false)
        .unwrap();
    let mut e = reopened(&e);
    e.create_pivot(1, HOME, "edit rows=2 columns=1 values=3,4", false)
        .unwrap();
    assert_eq!(rule_areas(&e, NUMBERS), areas_of(start));
    assert_eq!(data_fields(&e), both);
}

/// Several values of one field are told apart by how they are summarized and shown.
#[test]
fn values_of_one_field_are_not_mixed_up() {
    let rules = [(71, "B3:B4"), (72, "C3:C4"), (73, "D3:D4")];
    let rules: String = rules.map(|(number, area)| rule(number, area)).concat();
    let spec = "rows=2 values=3,3:sum:percentOfTotal,3:max";
    let file =
        file_of(&report(spec, false)).after("xl/worksheets/sheet2.xml", "</sheetData>", &rules);
    let areas = |e: &EditSession| rule_areas(e, [71, 72, 73]);
    for (values, expected) in [
        ("3:max,3:sum:percentOfTotal", ["", "C3:C4", "B3:B4"]),
        ("3:sum:percentOfTotal,3:max,3", ["D3:D4", "B3:B4", "C3:C4"]),
        // The first one is shown in another way, and the others are still themselves.
        (
            "3:sum:percentOfTotal,3:sum:runTotal:2,3:max",
            ["C3:C4", "B3:B4", "D3:D4"],
        ),
    ] {
        let mut e = opened(&file);
        let start = areas(&e);
        let edit = format!("edit rows=2 values={values}");
        e.create_pivot(1, HOME, &edit, false).unwrap();
        assert_eq!(areas(&e), areas_of(expected), "{values}");
        assert_eq!(areas(&reopened(&e)), areas_of(expected), "{values}");
        assert!(e.undo());
        assert_eq!(areas(&e), start, "{values}");
        assert!(e.redo());
        assert_eq!(areas(&e), areas_of(expected), "{values}");
    }
    // Excel opens no file where two data fields have the same name.
    let mut e = reopened(&report(
        "rows=1 values=3:sum:difference:1:45292,3:sum:difference:1:45293",
        false,
    ));
    let edit = "edit rows=1 values=3:sum:difference:1:45323,3:sum:difference:1:45292,3:sum:difference:1:45293";
    e.create_pivot(1, HOME, edit, false).unwrap();
    let fields = data_fields(&e);
    let names: std::collections::BTreeSet<_> = fields.iter().map(|field| &field[1]).collect();
    assert_eq!((fields.len(), names.len()), (3, 3), "{fields:?}");
    let layout = reopened(&e).pivot_layout(1, 1, 0).unwrap().2;
    assert_eq!(Some(layout.as_str()), edit.strip_prefix("edit "));
}

/// Another program can have an element with the same name in an extension of its own.
#[test]
fn extensions_of_other_programs_say_nothing_about_a_value() {
    let other = r#"<ext uri="{00000000-1111-2222-3333-444444444444}"><v:dataField xmlns:v="urn:vendor" pivotShowAs="rankAscending" mark="kept"/></ext>"#;
    let file = file_of(&report("rows=2 values=3", false));
    let text = file.text(TABLE);
    let start = text.find("<dataField ").unwrap();
    let end = start + text[start..].find("/>").unwrap();
    let old = text[start..end + 2].to_owned();
    let new = format!("{}><extLst>{other}</extLst></dataField>", &text[start..end]);
    let mut e = opened(&file.replace(TABLE, &old, &new));
    let layout = |e: &EditSession| e.pivot_layout(1, 1, 0).unwrap().2;
    assert_eq!(layout(&e), "rows=2 values=3:sum");
    for (way, count) in [
        (":rankDescending:2", 1),
        (":percentOfParentRow", 1),
        (":runTotal:2", 0),
        (":rankAscending:2", 1),
        ("", 0),
    ] {
        let spec = format!("rows=2 values=3:sum{way}");
        e.create_pivot(1, HOME, &format!("edit {spec}"), false)
            .unwrap();
        let text = file_of(&e).text(TABLE).to_owned();
        assert_eq!(text.matches(other).count(), 1, "{way}: {text}");
        let own = text.matches("<x14:dataField ").count();
        assert_eq!(own, count, "{way}: {text}");
        e = reopened(&e);
        assert_eq!(layout(&e), spec);
    }
}

/// Rules and data fields follow the same value through many edits, with or without a file
/// between them.
#[test]
fn values_are_still_known_after_many_edits() {
    type State = (&'static str, [&'static str; 2], Vec<[&'static str; 3]>);
    let sheet = "xl/worksheets/sheet2.xml";
    let rules = [rule(71, "B3:B4"), rule(72, "C3:C4")].concat();
    let check = |e: &EditSession, (values, areas, fields): &State| {
        for e in [e, &reopened(e)] {
            assert_eq!(rule_areas(e, [71, 72]), areas_of(*areas), "{values}");
            assert_eq!(data_fields(e), *fields, "{values}");
        }
    };
    let cases: [(_, Vec<State>); 2] = [
        // Two values of one field, and the first one leaves.
        (
            [("Sum Sales", "Income"), ("Max Sales", "Highest")],
            vec![
                (
                    "3:sum,3:max",
                    ["B3:B4", "C3:C4"],
                    vec![["2", "Income", "Income"], ["2", "Highest", "Highest"]],
                ),
                ("3:max", ["", "B3:B4"], vec![["2", "Highest", "Highest"]]),
                ("3:min", ["", "B3:B4"], vec![["2", "Min Sales", "Highest"]]),
            ],
        ),
        // One that is gone does not come back with a new one that is like it.
        (
            [("Sum Sales", "Income"), ("Sum Cost", "Spent")],
            vec![
                (
                    "3:sum,4:sum",
                    ["B3:B4", "C3:C4"],
                    vec![["2", "Income", "Income"], ["3", "Spent", "Spent"]],
                ),
                ("4:sum", ["", "B3:B4"], vec![["3", "Spent", "Spent"]]),
                ("3:sum", ["", ""], vec![["2", "Sum Sales", ""]]),
                (
                    "4:sum,3:sum",
                    ["", ""],
                    vec![["3", "Sum Cost", ""], ["2", "Sum Sales", ""]],
                ),
            ],
        ),
    ];
    for (names, states) in cases {
        let spec = format!("rows=2 values={}", states[0].0);
        let file = marked(file_of(&report(&spec, false)), &names);
        let file = file.after(sheet, "</sheetData>", &rules);
        let mut e = opened(&file);
        let mut saved = opened(&file);
        check(&e, &states[0]);
        for state in &states[1..] {
            let edit = format!("edit rows=2 values={}", state.0);
            e.create_pivot(1, HOME, &edit, false).unwrap();
            check(&e, state);
            saved.create_pivot(1, HOME, &edit, false).unwrap();
            saved = reopened(&saved);
            check(&saved, state);
        }
        for state in states.iter().rev().skip(1) {
            assert!(e.undo());
            check(&e, state);
        }
        for state in &states[1..] {
            assert!(e.redo());
            check(&e, state);
        }
    }
    // The same with nothing else in the table.
    let file = file_of(&report("rows=2 values=3:sum", false));
    let mut e = opened(&marked(file, &[("Sum Sales", "Income")]));
    for (values, field) in [
        ("4:sum", ["3", "Sum Cost", ""]),
        ("3:sum", ["2", "Sum Sales", ""]),
    ] {
        let edit = format!("edit rows=2 values={values}");
        e.create_pivot(1, HOME, &edit, false).unwrap();
        assert_eq!(data_fields(&e), [field], "{values}");
    }
    assert!(e.undo() && e.undo());
    assert_eq!(data_fields(&e), [["2", "Income", "Income"]]);
}

/// New items stay where they are when more come, as if the file was saved between.
#[test]
fn new_items_keep_their_places_after_many_refreshes() {
    let names = |e: &EditSession| -> Vec<String> {
        let name = |r| value(e, r, 0).to_plain_string();
        (2..5).map(name).collect()
    };
    let is = |e: &EditSession, items: [&str; 3], totals: [&str; 4]| {
        assert_eq!(names(e), items);
        assert_eq!(column(e), totals);
    };
    let running = "edit rows=2 values=3:sum:runTotal:2";
    for has_file_between in [false, true] {
        let mut e = by_hand("rows=2");
        e.create_pivot(1, HOME, running, false).unwrap();
        assert_eq!(column(&e), ["10", "100", ""]);
        e.set_cell_input(0, 1, 1, "Zulu").unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        let first = (["West", "East", "Zulu"], ["10", "70", "100", ""]);
        is(&e, first.0, first.1);
        if has_file_between {
            e = reopened(&e);
        }
        e.set_cell_input(0, 3, 1, "Aden").unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        let second = (["West", "Zulu", "Aden"], ["10", "40", "100", ""]);
        for _ in 0..2 {
            is(&e, second.0, second.1);
            let mut again = reopened(&e);
            is(&again, second.0, second.1);
            again.create_pivot(1, HOME, "refresh", false).unwrap();
            is(&again, second.0, second.1);
            assert!(e.undo());
            is(&e, first.0, first.1);
            assert!(e.redo());
        }
        if has_file_between {
            continue;
        }
        // An item whose refresh is undone has no place any more.
        for _ in 0..4 {
            assert!(e.undo());
        }
        assert_eq!(column(&e), ["10", "100", ""]);
        e.set_cell_input(0, 1, 1, "Aden").unwrap();
        e.set_cell_input(0, 3, 1, "Zulu").unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        is(&e, ["West", "Aden", "Zulu"], ["10", "40", "100", ""]);
    }

    // One that others are compared with has a place too, also before it has any values.
    for has_file_between in [false, true] {
        let mut e = by_hand("rows=2");
        let edit = "edit rows=2 values=3:sum:difference:2:Nizwa";
        e.create_pivot(1, HOME, edit, false).unwrap();
        if has_file_between {
            e = reopened(&e);
        }
        e.set_cell_input(0, 1, 1, "Aden").unwrap();
        e.set_cell_input(0, 3, 1, "Nizwa").unwrap();
        e.create_pivot(1, HOME, running, false).unwrap();
        is(&e, ["West", "Nizwa", "Aden"], ["10", "70", "100", ""]);
    }
}

/// Items that leave the source and come back have the places that they had, also when the file
/// was saved while they were gone.
#[test]
fn items_that_come_back_have_their_places() {
    let set = |e: &mut EditSession, row, item: &str| {
        e.set_cell_input(0, row, 1, item).unwrap();
    };
    let refresh = |e: &mut EditSession| {
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    };
    let running = "edit rows=2 values=3:sum:runTotal:2";
    // The new item leaves for another new one, or for the one that was there before.
    for next in ["Aden", "East"] {
        for saves in 0..3 {
            let mut e = by_hand("rows=2");
            e.create_pivot(1, HOME, running, false).unwrap();
            for item in ["Zulu", next] {
                set(&mut e, 1, item);
                refresh(&mut e);
            }
            for _ in 0..saves {
                e = reopened(&e);
                refresh(&mut e);
            }
            set(&mut e, 1, "Aden");
            set(&mut e, 3, "Zulu");
            refresh(&mut e);
            let names = (2..5).map(|r| value(&e, r, 0).to_plain_string());
            let names: Vec<_> = names.collect();
            assert_eq!(names, ["West", "Zulu", "Aden"], "{next}, {saves} saves");
            let totals = ["10", "70", "100", ""];
            assert_eq!(column(&e), totals, "{next}, {saves} saves");
            assert_eq!(column(&reopened(&e)), totals, "{next}, {saves} saves");
        }
    }

    // The file still says what kind of value the item is.
    for (item, saved) in [
        ("45300", r#"<n v="45300"/>"#),
        ("TRUE", r#"<b v="1"/>"#),
        ("#N/A", r##"<e v="#N/A"/>"##),
        ("", "<m/>"),
        ("Zulu", r#"<s v="Zulu"/>"#),
    ] {
        let mut e = by_hand("rows=2");
        e.create_pivot(1, HOME, running, false).unwrap();
        for item in [item, "45310"] {
            set(&mut e, 1, item);
            refresh(&mut e);
        }
        let file = file_of(&e);
        let text = file.text(CACHE);
        assert!(text.contains(r#"<sharedItems count="4">"#), "{text}");
        assert_eq!(text.matches(saved).count(), 1, "{item}: {text}");
        let list = r#"<items count="4"><item x="1" h="0"/><item x="0" h="0"/><item x="3" h="0"/><item x="2" h="0"/></items>"#;
        let text = file.text(TABLE);
        assert!(text.contains(list), "{item}: {text}");
        let mut again = opened(&file);
        for e in [&mut e, &mut again] {
            set(e, 3, item);
            refresh(e);
            assert_eq!(column(e), ["10", "70", "100", ""], "{item}");
        }
    }

    // Also if others are compared with it, which only gives its name.
    let mut e = by_hand("rows=2");
    for item in ["45300", "45310"] {
        set(&mut e, 1, item);
        refresh(&mut e);
    }
    let edit = "edit rows=2 values=3:sum:difference:2:45300";
    e.create_pivot(1, HOME, edit, false).unwrap();
    let file = file_of(&e);
    let text = file.text(CACHE);
    assert_eq!(text.matches(r#"<n v="45300"/>"#).count(), 1, "{text}");
    assert!(!text.contains(r#"<s v="45300"/>"#), "{text}");
    let text = file.text(TABLE);
    assert!(text.contains(r#"baseItem="2""#), "{text}");
}

/// The table with one way to say that an item is shown. A save can take `h` out of an item.
fn shown_items(file: &package::Package) -> String {
    let table = file.text(TABLE).replace(r#" h="0""#, "");
    table.replace(" />", "/>")
}

/// A text and a number, a logical value or an error are two items, also if they look the same.
#[test]
fn a_text_is_not_the_value_that_looks_like_it() {
    let refresh = |e: &mut EditSession| {
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    };
    let running = "edit rows=2 values=3:sum:runTotal:2";
    let totals = ["30", "40", "100", ""];
    for (item, text, typed) in [
        ("45300", r#"<s v="45300"/>"#, r#"<n v="45300"/>"#),
        ("TRUE", r#"<s v="TRUE"/>"#, r#"<b v="1"/>"#),
        ("#N/A", r##"<s v="#N/A"/>"##, r##"<e v="#N/A"/>"##),
    ] {
        for has_file_between in [false, true] {
            let mut e = by_hand("rows=2");
            e.create_pivot(1, HOME, running, false).unwrap();
            // The text is the first new item, and the other value is the last one.
            let quoted = format!("'{item}");
            for (row, new) in [(1, quoted.as_str()), (2, "Aden"), (3, item)] {
                e.set_cell_input(0, row, 1, new).unwrap();
                refresh(&mut e);
                if has_file_between {
                    e = reopened(&e);
                }
            }
            for _ in 0..2 {
                assert_eq!(column(&e), totals, "{item}, {has_file_between}");
                let file = file_of(&e);
                let cache = file.text(CACHE);
                assert_eq!(cache.matches(text).count(), 1, "{cache}");
                assert_eq!(cache.matches(typed).count(), 1, "{cache}");
                let list = r#"<items count="5"><item x="1"/><item x="0"/><item x="2"/><item x="3"/><item x="4"/></items>"#;
                let table = shown_items(&file);
                assert!(table.contains(list), "{item}: {table}");
                e = opened(&file);
                refresh(&mut e);
            }
            if item != "45300" {
                continue;
            }
            // A name can be that of both. The number is the first of them when sorted, and the
            // file says the same.
            let edit = "edit rows=2 values=3:sum:difference:2:45300";
            e.create_pivot(1, HOME, edit, false).unwrap();
            for _ in 0..2 {
                assert_eq!(column(&e), ["-30", "-50", "", ""]);
                let file = file_of(&e);
                let table = file.text(TABLE);
                assert!(table.contains(r#"baseItem="4""#), "{table}");
                e = opened(&file);
                refresh(&mut e);
            }
        }
    }
}

/// The same in a file that this program makes.
#[test]
fn a_new_file_keeps_a_text_and_a_number_that_look_the_same() {
    let made = |spec: &str| -> EditSession {
        let mut e = sales();
        e.set_cell_input(0, 1, 1, "'45300").unwrap();
        e.set_cell_input(0, 3, 1, "45300").unwrap();
        e.create_pivot(0, RANGE, spec, false).unwrap();
        e
    };
    let e = made("rows=2 values=3:sum:difference:2:45300");
    let differences = ["", "-30", "-50", ""];
    assert_eq!(column(&e), differences);
    let file = file_of(&e);
    let cache = file.text(CACHE);
    let shared =
        r#"<sharedItems count="3"><s v="45300"/><s v="West"/><n v="45300"/></sharedItems>"#;
    assert!(cache.contains(shared), "{cache}");
    // Each record has the item of its own kind.
    let records = file.text("xl/pivotCache/pivotCacheRecords1.xml");
    let ids = records.split(r#"<x v=""#).skip(1);
    let ids: Vec<_> = ids.map(|rest| rest.split('"').next().unwrap()).collect();
    assert_eq!(ids, ["0", "1", "2"], "{records}");
    let table = file.text(TABLE);
    let list = r#"<item x="2" h="0"/><item x="0" h="0"/><item x="1" h="0"/>"#;
    assert!(table.contains(list), "{table}");
    assert!(table.contains(r#"baseItem="0""#), "{table}");
    let mut again = opened(&file);
    again.create_pivot(1, HOME, "refresh", false).unwrap();
    assert_eq!(column(&again), differences);
    assert!(file_of(&again).text(CACHE).contains(shared));

    // A filter has names only, so it shows both.
    let file = file_of(&made("rows=1 values=3 filter=2:45300"));
    let table = file.text(TABLE);
    let list = r#"<item x="2" h="0"/><item x="0" h="0"/><item x="1" h="1"/>"#;
    assert!(table.contains(list), "{table}");

    // There is only one zero.
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "0").unwrap();
    e.set_cell_input(0, 3, 1, "-0").unwrap();
    e.create_pivot(0, RANGE, "rows=2 values=3", false).unwrap();
    assert_eq!(column(&e), ["90", "10", "100"]);
}

/// An error that left is still an error after many files, and comes back to its place.
#[test]
fn errors_in_the_list_of_a_field_stay_errors() {
    let mut e = by_hand("rows=2");
    let edit = "edit rows=2 values=3:sum:runTotal:2";
    e.create_pivot(1, HOME, edit, false).unwrap();
    let check = |e: &EditSession| {
        let file = file_of(e);
        let text = file.text(CACHE);
        assert_eq!(text.matches(r##"<e v="#N/A"/>"##).count(), 1, "{text}");
        assert!(!text.contains(r##"<s v="#N/A"/>"##), "{text}");
        opened(&file)
    };
    for item in ["#N/A", "Aden"] {
        e.set_cell_input(0, 1, 1, item).unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    }
    for _ in 0..2 {
        e = check(&e);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(column(&e), ["10", "70", "100", ""]);
    }
    e.set_cell_input(0, 3, 1, "#N/A").unwrap();
    e.create_pivot(1, HOME, "refresh", false).unwrap();
    for _ in 0..2 {
        let names = (2..5).map(|r| value(&e, r, 0).to_plain_string());
        let names: Vec<_> = names.collect();
        assert_eq!(names, ["West", "#N/A", "Aden"]);
        assert_eq!(column(&e), ["10", "70", "100", ""]);
        e = check(&e);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    }
}

/// A date with a time in the list of a field has more digits than the number in the cell.
#[test]
fn a_time_keeps_its_place_when_its_last_digits_differ() {
    let time = "45293.3368865741";
    let mut e = sales();
    e.set_cell_input(0, 2, 0, time).unwrap();
    let spec = "rows=1 values=3:sum:difference:1:45292";
    e.create_pivot(0, RANGE, spec, false).unwrap();
    let usual = r#"<item x="0" h="0"/><item x="1" h="0"/><item x="2" h="0"/>"#;
    let turned = r#"<item x="1" h="0"/><item x="0" h="0"/><item x="2" h="0"/>"#;
    let number = format!(r#"<n v="{time}"/>"#);
    let file = file_of(&e)
        .replace(CACHE, &number, r#"<d v="2024-01-02T08:05:07"/>"#)
        .replace(TABLE, usual, turned)
        .replace(TABLE, r#" sortType="ascending""#, "");
    let mut e = opened(&file);
    e.create_pivot(1, HOME, "edit rows=1 values=3", false)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(column(&e), ["10", "30", "60", "100"]);
        let file = file_of(&e);
        let cache = file.text(CACHE);
        assert!(!cache.contains(&number), "{cache}");
        let list = r#"<item x="1"/><item x="0"/><item x="2"/>"#;
        assert!(shown_items(&file).contains(list));
        e = opened(&file);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    }
}

/// Numbers that are the same in 15 digits are one item, in the results and in the file.
#[test]
fn a_sum_and_the_number_that_it_shows_are_one_item() {
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "0.3").unwrap();
    e.set_cell_input(0, 3, 1, "=0.1+0.2").unwrap();
    let spec = "rows=2 values=3:sum:difference:2:West";
    e.create_pivot(0, RANGE, spec, false).unwrap();
    let records = "xl/pivotCache/pivotCacheRecords1.xml";
    let text = file_of(&e).text(records).to_owned();
    let ids = text.split(r#"<x v=""#).skip(1);
    let ids: Vec<_> = ids.map(|rest| rest.split('"').next().unwrap()).collect();
    assert_eq!(ids, ["0", "1", "0"], "{text}");
    let shared = r#"<sharedItems count="2"><n v="0.3"/><s v="West"/></sharedItems>"#;
    for _ in 0..2 {
        assert_eq!(column(&e), ["80", "", ""]);
        let file = file_of(&e);
        let cache = file.text(CACHE);
        assert!(cache.contains(shared), "{cache}");
        assert_eq!(file.text(TABLE).matches("<item ").count(), 2);
        e = opened(&file);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    }

    // The same in a file whose field has an order of its own.
    let mut e = by_hand("rows=2");
    e.set_cell_input(0, 1, 1, "0.3").unwrap();
    e.set_cell_input(0, 3, 1, "=0.1+0.2").unwrap();
    let edit = "edit rows=2 values=3:sum:runTotal:2";
    e.create_pivot(1, HOME, edit, false).unwrap();
    for _ in 0..2 {
        assert_eq!(column(&e), ["10", "100", ""]);
        let file = file_of(&e);
        let cache = file.text(CACHE);
        assert_eq!(cache.matches(r#"<n v="0.3"#).count(), 1, "{cache}");
        assert_eq!(file.text(TABLE).matches("<item ").count(), 3);
        e = opened(&file);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    }
}

/// Two regions are the text 45300 and the number 45300.
fn two_with_one_name() -> EditSession {
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "'45300").unwrap();
    e.set_cell_input(0, 3, 1, "45300").unwrap();
    e
}

/// A file whose values are compared with the text. The number is the first item of the field
/// and the text the second one.
fn compared_with_a_text() -> package::Package {
    let mut e = two_with_one_name();
    let spec = "rows=2 values=3:sum:difference:2:45300";
    e.create_pivot(0, RANGE, spec, false).unwrap();
    file_of(&e).replace(TABLE, r#"baseItem="0""#, r#"baseItem="1""#)
}

/// A file says which item others are compared with, also if another one has the same name.
#[test]
fn values_are_compared_with_the_item_of_the_file() {
    let file = compared_with_a_text();
    let refresh = |e: &mut EditSession| {
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    };
    let differences = ["30", "", "-20", ""];
    let check = |e: &EditSession, step: &str| {
        assert_eq!(column(e), differences, "{step}");
        let file = file_of(e);
        let table = file.text(TABLE);
        assert_eq!(
            table.matches(r#"baseItem="1""#).count(),
            1,
            "{step}: {table}"
        );
        assert!(!table.contains(r#"baseItem="0""#), "{step}: {table}");
        opened(&file)
    };
    let mut start = opened(&file);
    refresh(&mut start);
    let mut again = check(&start, "refresh");
    refresh(&mut again);
    check(&again, "refresh after a save");
    for step in [
        // One more value, and another summary of the same one.
        "edit rows=2 values=3:sum:difference:2:45300,4",
        "edit rows=2 values=3:max:difference:2:45300",
    ] {
        let mut e = opened(&file);
        refresh(&mut e);
        e.create_pivot(1, HOME, step, false).unwrap();
        for _ in 0..2 {
            let mut again = check(&e, step);
            refresh(&mut again);
            check(&again, step);
            assert!(e.undo());
            check(&e, "undo");
            assert!(e.redo());
        }
    }

    // The item stays the same one while it is gone, and when it comes back.
    let mut e = opened(&file);
    e.set_cell_input(0, 1, 1, "Aden").unwrap();
    refresh(&mut e);
    let table = file_of(&e).text(TABLE).to_owned();
    assert!(table.contains(r#"baseItem="1""#), "{table}");
    for mut e in [reopened(&e), e] {
        e.set_cell_input(0, 1, 1, "'45300").unwrap();
        refresh(&mut e);
        check(&e, "back again");
    }

    // Another one is another one.
    let mut e = opened(&file);
    refresh(&mut e);
    let edit = "edit rows=2 values=3:sum:difference:2:West";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(column(&e), ["50", "20", "", ""]);
    assert!(file_of(&e).text(TABLE).contains(r#"baseItem="2""#));
    assert!(e.undo());
    check(&e, "undo of another item");
}

/// The item stays the same one if only the way to compare with it is another.
#[test]
fn another_way_to_compare_keeps_the_item_of_the_file() {
    let check = |e: &EditSession, expected: [&str; 4], step: &str| {
        let mut again = opened(&file_of(e));
        again.create_pivot(1, HOME, "refresh", false).unwrap();
        for e in [e, &again] {
            assert_eq!(column(e), expected, "{step}");
            let text = file_of(e).text(TABLE).to_owned();
            assert!(text.contains(r#"baseItem="1""#), "{step}: {text}");
        }
    };
    let start = ["30", "", "-20", ""];
    for (mode, expected) in [
        ("percentDiff", ["1", "", "-0.67", ""]),
        ("percent", ["2", "1", "0.33", ""]),
    ] {
        let mut e = opened(&compared_with_a_text());
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        check(&e, start, "refresh");
        let edit = format!("edit rows=2 values=3:sum:{mode}:2:45300");
        e.create_pivot(1, HOME, &edit, false).unwrap();
        for _ in 0..2 {
            check(&e, expected, mode);
            assert!(e.undo());
            check(&e, start, "undo");
            assert!(e.redo());
        }
        let edit = "edit rows=2 values=3:sum:difference:2:45300";
        e.create_pivot(1, HOME, edit, false).unwrap();
        check(&e, start, "back again");
    }
}

/// A name that somebody chooses means an item that is there, and not one that only the file
/// still has.
#[test]
fn a_chosen_name_is_an_item_that_is_there() {
    let west = "edit rows=2 values=3:sum:difference:2:West";
    let named = "edit rows=2 values=3:sum:difference:2:45300";
    let expected = ["", "40", ""];
    for has_files_between in [false, true] {
        let next = |e: EditSession| match has_files_between {
            true => reopened(&e),
            false => e,
        };
        let mut e = opened(&compared_with_a_text());
        e.create_pivot(1, HOME, west, false).unwrap();
        let mut e = next(e);
        // The number leaves, and the text stays.
        e.set_cell_input(0, 3, 1, "West").unwrap();
        let mut e = next(e);
        e.create_pivot(1, HOME, named, false).unwrap();
        for _ in 0..2 {
            assert_eq!(column(&e), expected, "{has_files_between}");
            // The list of the file still has the number in front of the text.
            let file = file_of(&e);
            let table = file.text(TABLE);
            assert!(table.contains(r#"baseItem="1""#), "{table}");
            let mut again = opened(&file);
            for _ in 0..2 {
                again.create_pivot(1, HOME, "refresh", false).unwrap();
                assert_eq!(column(&again), expected, "{has_files_between}");
                again = reopened(&again);
            }
            assert!(e.undo());
            assert!(e.redo());
        }
    }

    // The same in new files, which have all items of the source.
    let first = MergedRange::clamped(0, 0, 0, 0);
    let mut left = two_with_one_name();
    let spec = west.strip_prefix("edit ").unwrap();
    left.create_pivot(0, RANGE, spec, false).unwrap();
    left.set_cell_input(0, 3, 1, "West").unwrap();
    left.create_pivot(1, first, named, false).unwrap();
    // Here the number is in the source, but the filter does not show it.
    let mut hidden = two_with_one_name();
    let spec = "rows=2 values=3:sum:difference:2:45300 filter=1:45292|45293";
    hidden.create_pivot(0, RANGE, spec, false).unwrap();
    for (e, expected, item) in [
        (left, expected, r#"baseItem="0""#),
        (hidden, ["", "-20", ""], r#"baseItem="1""#),
    ] {
        assert_eq!(column(&e), expected, "{item}");
        let file = file_of(&e);
        let table = file.text(TABLE);
        assert!(table.contains(item), "{item}: {table}");
        let mut again = opened(&file);
        again.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(column(&again), expected, "{item} after a save");
    }
}

/// How many names of items that the source did not have are in the table.
fn open_names(file: &package::Package) -> usize {
    file.text(TABLE).matches("<jadawel:baseItem ").count()
}

/// A refresh keeps the item that others are compared with, also in a report that no file has
/// yet. Somebody who edits the report and changes nothing chooses the name again.
#[test]
fn a_refresh_does_not_choose_another_item() {
    let named = "rows=2 values=3:sum:difference:2:45300";
    let unknown = ["#N/A", "#N/A", ""];
    let found = ["", "40", ""];
    let refresh = |e: &mut EditSession| {
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    };
    for has_file_between in [false, true] {
        let mut e = two_with_one_name();
        e.create_pivot(0, RANGE, named, false).unwrap();
        assert_eq!(column(&e), ["", "-30", "-50", ""]);
        if has_file_between {
            e = reopened(&e);
        }
        // The number leaves, and the text stays.
        e.set_cell_input(0, 3, 1, "West").unwrap();
        for _ in 0..2 {
            refresh(&mut e);
            assert_eq!(column(&e), unknown, "{has_file_between}");
        }
        let mut again = reopened(&e);
        refresh(&mut again);
        assert_eq!(column(&again), unknown, "{has_file_between}");
        for mut e in [e, again] {
            let edit = format!("edit {named}");
            e.create_pivot(1, HOME, &edit, false).unwrap();
            for _ in 0..2 {
                assert_eq!(column(&e), found, "{has_file_between}");
                let mut again = reopened(&e);
                refresh(&mut again);
                assert_eq!(column(&again), found, "{has_file_between}");
                assert!(e.undo());
                assert_eq!(column(&e), unknown, "{has_file_between}");
                assert!(e.redo());
            }
        }
    }
}

/// The name of an item that is not there yet can be that of any kind of value, also after a
/// file.
#[test]
fn a_name_without_an_item_waits_for_any_kind_of_value() {
    let named = "rows=2 values=3:sum:difference:2:45300";
    let found = ["", "30", "-20", ""];
    let refresh = |e: &mut EditSession| {
        e.create_pivot(1, HOME, "refresh", false).unwrap();
    };
    for saves in 0..3 {
        let mut e = report(named, false);
        for _ in 0..saves {
            let file = file_of(&e);
            assert_eq!(open_names(&file), 1, "{}", file.text(TABLE));
            assert!(file.text(CACHE).contains(r#"<s v="45300"/>"#));
            e = opened(&file);
            refresh(&mut e);
        }
        assert_eq!(column(&e), ["#N/A", "#N/A", ""], "{saves} saves");
        e.set_cell_input(0, 1, 1, "45300").unwrap();
        for _ in 0..2 {
            refresh(&mut e);
            assert_eq!(column(&e), found, "{saves} saves");
            let file = file_of(&e);
            assert_eq!(open_names(&file), 0, "{}", file.text(TABLE));
            e = opened(&file);
        }
    }

    // A file that has the text and does not say more means the text.
    let mut e = sales();
    e.set_cell_input(0, 1, 1, "'45300").unwrap();
    e.create_pivot(0, RANGE, named, false).unwrap();
    let file = file_of(&e);
    assert!(file.text(CACHE).contains(r#"<s v="45300"/>"#));
    assert_eq!(open_names(&file), 0);
    let mut e = opened(&file);
    refresh(&mut e);
    assert_eq!(column(&e), found);
    e.set_cell_input(0, 1, 1, "45300").unwrap();
    refresh(&mut e);
    assert_eq!(column(&e), ["#N/A", "#N/A", "#N/A", ""]);
}

/// The name of such an item comes and goes, and other extensions stay.
#[test]
fn a_name_without_an_item_leaves_other_extensions() {
    let file = file_of(&report("rows=2 values=3:sum", false));
    let mut e = opened(&marked(file, &[("Sum Sales", "Income")]));
    for (way, names, newer) in [
        ("difference:2:45300", 1, 0),
        ("percent:2:45301", 1, 0),
        ("percentOfParentRow", 0, 1),
        ("difference:2:45300", 1, 0),
        ("difference:2:West", 0, 0),
    ] {
        let spec = format!("rows=2 values=3:sum:{way}");
        e.create_pivot(1, HOME, &format!("edit {spec}"), false)
            .unwrap();
        let file = file_of(&e);
        let table = file.text(TABLE);
        assert_eq!(open_names(&file), names, "{way}: {table}");
        assert_eq!(table.matches("<x14:dataField ").count(), newer, "{way}");
        assert_eq!(table.matches(r#"mark="Income""#).count(), 1, "{way}");
        e = opened(&file);
        assert_eq!(e.pivot_layout(1, 1, 0).unwrap().2, spec);
    }
}

/// An edit of something else has the names of all items too, but chooses no other ones.
#[test]
fn an_edit_of_something_else_does_not_choose_another_item() {
    let named = "rows=2 values=3:sum:difference:2:45300";
    let edit = |e: &mut EditSession, spec: &str| {
        e.create_pivot(1, HOME, &format!("edit {spec}"), false)
            .unwrap();
    };
    // All lines but the total are compared with an item that is gone.
    let check = |e: &EditSession, step: &str| {
        let column = column(e);
        let (total, items) = column.split_last().unwrap();
        assert_eq!(total, "", "{step}");
        assert!(items.iter().all(|v| v == "#N/A"), "{step}: {column:?}");
    };
    let found = ["", "40", ""];
    for has_file in [false, true] {
        let start = || {
            let mut e = two_with_one_name();
            e.create_pivot(0, RANGE, named, false).unwrap();
            if has_file {
                e = reopened(&e);
            }
            // The number leaves, and the text stays.
            e.set_cell_input(0, 3, 1, "West").unwrap();
            e.create_pivot(1, HOME, "refresh", false).unwrap();
            check(&e, "refresh");
            e
        };
        for other in [
            "rows=2 values=3:sum:difference:2:45300,4",
            "rows=2 values=3:max:difference:2:45300",
            "rows=2 values=3:sum:percentDiff:2:45300",
            "rows=2,1 values=3:sum:difference:2:45300",
            "rows=2 values=3:sum:difference:2:45300 filter=1:45292|45293|45323",
        ] {
            let mut e = start();
            edit(&mut e, other);
            check(&e, other);
            assert!(e.undo());
            check(&e, "undo");
            assert!(e.redo());
            check(&e, other);
            // The way back is a change too. Only the same once more is not.
            edit(&mut e, named);
            check(&e, "back again");
            edit(&mut e, named);
            assert_eq!(column(&e), found, "after {other}");
        }
        // One more value, and then a file.
        let mut e = start();
        edit(&mut e, "rows=2 values=3:sum:difference:2:45300,4");
        let mut e = reopened(&e);
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        check(&e, "refresh after a save");
        // Another item, and then this name.
        let mut e = start();
        edit(&mut e, "rows=2 values=3:sum:difference:2:West");
        edit(&mut e, named);
        assert_eq!(column(&e), found);
    }
}

/// An item that has only a name is no other item with that name, which another program can
/// choose and leave the extension as it is.
#[test]
fn an_item_that_another_program_chooses_is_that_item() {
    let file = || file_of(&report("rows=2 values=3:sum:difference:2:45300", false));
    let text = r#"<s v="45300"/>"#;
    let number = r#"<n v="45300"/>"#;
    // The number and the text are both in the list, and the number is the first one.
    let both = || {
        let end = "</sharedItems>";
        file()
            .replace(
                CACHE,
                r#"<sharedItems count="3">"#,
                r#"<sharedItems count="4">"#,
            )
            .replace(CACHE, end, &format!("{number}{end}"))
            .replace(
                TABLE,
                r#"<items count="3"><item x="2" h="0"/>"#,
                r#"<items count="4"><item x="3" h="0"/><item x="2" h="0"/>"#,
            )
    };
    let found = ["", "30", "-20", ""];
    let unknown = ["#N/A", "#N/A", "#N/A", ""];
    for (step, file, item, expected) in [
        ("a number for the name", file(), "45300", found),
        ("a text for the name", file(), "'45300", found),
        (
            "another kind",
            file().replace(CACHE, text, number),
            "'45300",
            unknown,
        ),
        ("another item in the same place", both(), "'45300", unknown),
        (
            "another place",
            both().replace(TABLE, r#"baseItem="0""#, r#"baseItem="1""#),
            "45300",
            unknown,
        ),
    ] {
        assert_eq!(open_names(&file), 1, "{step}");
        let mut e = opened(&file);
        e.set_cell_input(0, 1, 1, item).unwrap();
        e.create_pivot(1, HOME, "refresh", false).unwrap();
        assert_eq!(column(&e), expected, "{step}");
    }

    // The same name in another field.
    let shared = format!(
        r#"<cacheField name="Date"><sharedItems count="1">{text}</sharedItems></cacheField>"#
    );
    let file = file()
        .replace(CACHE, r#"<cacheField name="Date"/>"#, &shared)
        .replace(
            TABLE,
            r#"<pivotFields count="4"><pivotField/>"#,
            r#"<pivotFields count="4"><pivotField><items count="1"><item x="0"/></items></pivotField>"#,
        )
        .replace(TABLE, r#"baseField="1""#, r#"baseField="0""#);
    assert_eq!(open_names(&file), 1);
    let mut e = opened(&file);
    e.set_cell_input(0, 1, 0, "45300").unwrap();
    let edit = "edit rows=1 values=3:sum:difference:1:45300";
    e.create_pivot(1, HOME, edit, false).unwrap();
    assert_eq!(column(&e), unknown);
}
