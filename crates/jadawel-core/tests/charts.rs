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

#[test]
fn round_steps_have_headroom_and_cross_zero() {
    let mut session = seed();
    session.set_cell_input(0, 1, 1, "34").unwrap();
    session.set_cell_input(0, 3, 1, "19").unwrap();
    session
        .insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
        .unwrap();
    let mut chart = session.workbook().sheets[0].charts[0].clone();
    assert_eq!(chart.axis(), (0., 10., 4));
    chart.series[0].cached_values = vec![-11., 22., 30.];
    let (min, step, n) = chart.axis();
    assert!(min < -11. && min + step * n as f64 > 30.);
    assert_eq!((min / step).fract(), 0.);
    chart.series[0].cached_values.fill(0.);
    assert_eq!(chart.axis(), (0., 1., 4));
}

fn raw_chart(bytes: &[u8], part: &str) -> Vec<u8> {
    use std::io::{Cursor, Read};
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut xml = Vec::new();
    archive
        .by_name(part)
        .unwrap()
        .read_to_end(&mut xml)
        .unwrap();
    xml
}

#[test]
fn unchanged_import_preserves_chart_bytes_even_with_missing_caches() {
    let input = include_bytes!("fixtures/existing-chart.xlsx");
    let mut s = EditSession::open(input, Some("source.xlsx"), &SecurityLimits::default()).unwrap();
    s.set_cell_input(0, 99, 4, "خارج النطاق").unwrap();
    let output = write_xlsx(s.workbook()).unwrap();
    assert_eq!(
        raw_chart(input, "xl/charts/chart1.xml"),
        raw_chart(&output, "xl/charts/chart1_1.xml")
    );
    s.rename_sheet(0, "فرع النخيل").unwrap();
    s.insert_rows(0, 1, 1).unwrap();
    s.insert_cols(0, 1, 1).unwrap();
    let xml = String::from_utf8(raw_chart(
        &write_xlsx(s.workbook()).unwrap(),
        "xl/charts/chart1_1.xml",
    ))
    .unwrap();
    assert!(xml.contains("'فرع النخيل'!$C$3:$C$5"), "{xml}");
    assert!(xml.contains("'فرع النخيل'!C1"));
    s.delete_rows(0, 1, 1).unwrap();
    s.delete_cols(0, 1, 1).unwrap();
    let back = reload(&s);
    assert_eq!(
        back.workbook().sheets[0].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("'فرع النخيل'!$B$2:$B$4")
    );
}

#[test]
fn deleting_a_referenced_sheet_invalidates_its_chart_series() {
    let mut s = seed();
    s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
        .unwrap();
    s.add_sheet("Summary", false).unwrap();
    let mut book = s.workbook().clone();
    let chart = book.sheets[0].charts.remove(0);
    book.sheets[1].charts.push(chart);
    let mut s = reload(&EditSession::from_workbook(book));
    s.delete_sheet(0).unwrap();
    let saved = reload(&s);
    let series = &saved.workbook().sheets[0].charts[0].series[0];
    assert_eq!(series.values_formula.as_deref(), Some("#REF!"));
    assert_eq!(series.categories_formula.as_deref(), Some("#REF!"));
}

#[test]
fn table_rename_and_removal_follow_structured_chart_references() {
    let mut s = seed();
    let id = s
        .create_table(
            0,
            0,
            0,
            3,
            1,
            jadawel_core::TableCreateOptions {
                name: Some("Sales".into()),
                ..Default::default()
            },
        )
        .unwrap();
    s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
        .unwrap();
    let mut wb = s.workbook().clone();
    wb.sheets[0].charts[0].series[0].values_formula = Some("Sales[المبيعات]".into());
    let mut s = EditSession::from_workbook(wb);
    s.rename_table(0, id, "BranchSales").unwrap();
    let saved = reload(&s);
    assert_eq!(
        saved.workbook().sheets[0].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("BranchSales[المبيعات]")
    );
    s.remove_table(0, id).unwrap();
    assert_eq!(
        reload(&s).workbook().sheets[0].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("#REF!")
    );
}

fn linear_rgb(color: jadawel_core::model::Color) -> [f64; 3] {
    [color.r, color.g, color.b].map(|byte| {
        let v = f64::from(byte) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn oklab(color: jadawel_core::model::Color) -> [f64; 3] {
    let [r, g, b] = linear_rgb(color);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
}

#[test]
fn pie_slices_have_perceptual_separation_and_contrasting_neighbours() {
    let luminance = |color| {
        let [r, g, b] = linear_rgb(color);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let contrast = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for dark in [true, false] {
        let colors: Vec<_> = (0..12)
            .map(|i| jadawel_core::chart::pie_screen_color(i, dark))
            .collect();
        let background = if dark {
            luminance(jadawel_core::model::Color::rgb(33, 31, 40))
        } else {
            1.
        };
        for (i, &color) in colors.iter().enumerate() {
            assert!(contrast(luminance(color), background) >= 3.);
            assert!(contrast(luminance(color), luminance(colors[(i + 1) % colors.len()])) >= 2.);
            for &other in &colors[..i] {
                let distance = oklab(color)
                    .into_iter()
                    .zip(oklab(other))
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f64>()
                    .sqrt();
                assert!(
                    distance >= 0.08,
                    "{color:?} and {other:?} too similar: {distance}"
                );
            }
        }
    }
}

#[test]
fn escaped_table_headers_resolve_in_charts_after_save_and_rename() {
    for (header, token) in [("#Data", "'#Data"), ("A[B]", "A'[B']")] {
        let mut s = seed();
        s.set_cell_input(0, 0, 1, header).unwrap();
        let id = s
            .create_table(
                0,
                0,
                0,
                3,
                1,
                jadawel_core::TableCreateOptions {
                    name: Some("Sales".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
            .unwrap();
        let mut wb = s.workbook().clone();
        let series = &mut wb.sheets[0].charts[0].series[0];
        series.values_formula = Some(format!("Sales[{token}]"));
        series.cached_values.clear();
        let mut s = reload(&EditSession::from_workbook(wb));
        s.rename_table(0, id, "BranchSales").unwrap();
        s.set_cell_input(0, 1, 1, "77").unwrap();
        let saved = reload(&s);
        let wb = saved.workbook();
        let sheet = &wb.sheets[0];
        let chart = sheet.charts[0].resolved(wb, sheet);
        assert_eq!(
            chart.series[0].values_formula,
            Some(format!("BranchSales[{token}]"))
        );
        assert_eq!(chart.series[0].cached_values[0], 77.);
    }
}
