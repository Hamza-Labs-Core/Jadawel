// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    model::{ChartKind, MergedRange},
    write_xlsx, EditSession, SecurityLimits,
};

fn seed() -> EditSession {
    let mut s = EditSession::new_blank(true);
    s.rename_sheet(0, "فرع 'أ' & ب").unwrap();
    for (r, (label, value)) in [
        ("الشهر", "المبيعات"),
        ("يناير", "10"),
        ("فبراير", "20"),
        ("مارس", "=B2+B3"),
    ]
    .into_iter()
    .enumerate()
    {
        s.set_cell_input(0, r as u32, 0, label).unwrap();
        s.set_cell_input(0, r as u32, 1, value).unwrap();
    }
    s
}
fn reload(s: &EditSession) -> EditSession {
    let xlsx = write_xlsx(s.workbook()).unwrap();
    EditSession::open(&xlsx, Some("charts.xlsx"), &SecurityLimits::default()).unwrap()
}

#[test]
fn native_charts_follow_source_edits_and_survive_repeated_saves() {
    let mut s = seed();
    let kinds = [
        ChartKind::Column,
        ChartKind::Line,
        ChartKind::Pie,
        ChartKind::Area,
    ];
    for kind in kinds {
        s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), kind)
            .unwrap();
    }
    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].charts.len(), 3);
    assert!(s.redo());
    let mut reopened = reload(&s);
    reopened.set_cell_input(0, 1, 1, "42").unwrap();
    reopened.rename_sheet(0, "Branch & Sales").unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
        std::fs::write(
            std::path::Path::new(&dir).join("charts.xlsx"),
            write_xlsx(reopened.workbook()).unwrap(),
        )
        .unwrap();
    }
    let final_book = reload(&reopened);
    let charts = &final_book.workbook().sheets[0].charts;
    assert_eq!(charts.len(), 4);
    for (chart, kind) in charts.iter().zip(kinds) {
        assert_eq!(chart.kind, kind);
        assert_eq!(chart.title.as_deref(), Some("المبيعات"));
        let series = &chart.series[0];
        assert_eq!(series.cached_values, [42., 20., 62.]);
        assert_eq!(series.cached_categories, ["يناير", "فبراير", "مارس"]);
        assert_eq!(
            series.values_formula.as_deref(),
            Some("'Branch & Sales'!$B$2:$B$4")
        );
    }
}

#[test]
fn chart_validation_keeps_the_workbook_unchanged() {
    let mut s = seed();
    s.set_cell_input(0, 1, 1, "-10").unwrap();
    assert!(s
        .insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Pie)
        .is_err());
    assert!(s
        .insert_chart(0, MergedRange::clamped(0, 0, 3, 0), ChartKind::Line)
        .is_err());
    assert!(s.workbook().sheets[0].charts.is_empty());
}

#[test]
fn imported_chart_style_and_sources_survive_export() {
    use std::io::{Cursor, Read};
    let s = EditSession::open(
        include_bytes!("fixtures/existing-chart.xlsx"),
        Some("import.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/charts/chart1_1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(xml.contains("087873"));
    assert!(xml.contains("Sales &amp; returns"));
    let saved = reload(&s);
    let sheet = &saved.workbook().sheets[0];
    assert_eq!(sheet.charts[0].kind, ChartKind::Column);
    let resolved = sheet.charts[0].resolved(saved.workbook(), sheet);
    assert_eq!(resolved.series[0].cached_values, [23., 37., 28.]);
}
