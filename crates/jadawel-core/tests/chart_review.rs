// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    model::{ChartKind, ChartModel, MergedRange},
    write_xlsx, EditSession, SecurityLimits,
};
use std::io::{Cursor, Read};
const MIXED: &[u8] = include_bytes!("fixtures/mixed.xlsx");
fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("chart.xlsx"), &SecurityLimits::default()).unwrap()
}
fn part(bytes: &[u8], path: &str) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = Vec::new();
    z.by_name(path).unwrap().read_to_end(&mut out).unwrap();
    out
}
fn line(rows: u32) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (r, v) in ["Sales", "10", "20", "30"].iter().enumerate() {
        s.set_cell_input(0, r as u32, 1, v).unwrap();
    }
    s.insert_chart(0, MergedRange::clamped(0, 0, rows, 1), ChartKind::Line)
        .unwrap();
    s
}
fn resolved(s: &EditSession) -> ChartModel {
    let b = s.workbook();
    let sh = &b.sheets[0];
    sh.charts[0].resolved(b, sh)
}
#[test]
fn mixed_drawing_keeps_anchors_relationships_and_media() {
    let mut s = open(MIXED);
    s.set_cell_input(0, 0, 9, "edit").unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
        std::fs::write(std::path::Path::new(&dir).join("mixed-saved.xlsx"), &saved).unwrap();
    }
    for name in [
        "xl/drawings/drawing1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
        "xl/media/image1.png",
        "xl/charts/chart2.xml",
    ] {
        assert!(part(MIXED, name) == part(&saved, name), "{name}");
    }
}
#[test]
fn hidden_and_filtered() {
    assert_eq!(resolved(&open(MIXED)).series[0].cached_values, [10., 30.]);
    let mut s = line(3);
    s.filter_values(
        0,
        MergedRange::clamped(0, 0, 3, 1),
        1,
        ["10".into(), "30".into()].into_iter().collect(),
    )
    .unwrap();
    assert_eq!(resolved(&s).series[0].cached_values, [10., 30.]);
}
#[test]
fn missing_points_are_not_zeroes() {
    for v in ["", "=1/0"] {
        let mut s = line(3);
        s.set_cell_input(0, 2, 1, v).unwrap();
        let xml = String::from_utf8(part(
            &write_xlsx(s.workbook()).unwrap(),
            "xl/charts/chart1_1.xml",
        ))
        .unwrap();
        let numbers = xml
            .split("<c:numCache>")
            .nth(1)
            .unwrap()
            .split("</c:numCache>")
            .next()
            .unwrap();
        assert!(!numbers.contains(r#"idx="1""#));
        assert!(numbers.contains(r#"idx="2""#));
    }
}
#[test]
fn deleted_sources_clear_the_plot() {
    let mut s = line(3);
    s.delete_cols(0, 1, 1).unwrap();
    assert!(resolved(&s).series[0].cached_values.is_empty());
}
#[test]
fn growing_sources_are_live() {
    let mut s = line(4096);
    s.insert_rows(0, 2, 1).unwrap();
    s.set_cell_input(0, 1, 1, "999").unwrap();
    assert_eq!(resolved(&s).series[0].cached_values[0], 999.);
}
#[test]
fn series_after_32_are_live() {
    let mut b = line(3).workbook().clone();
    let series = &mut b.sheets[0].charts[0].series;
    series.resize(33, series[0].clone());
    let mut s = EditSession::from_workbook(b);
    s.set_cell_input(0, 1, 1, "999").unwrap();
    assert_eq!(resolved(&s).series[32].cached_values[0], 999.);
}
#[test]
fn headings_follow_cells_across_reload() {
    let mut s = line(3);
    s.set_cell_input(0, 0, 1, "Costs").unwrap();
    assert_eq!(resolved(&s).series[0].name.as_deref(), Some("Costs"));
    let mut saved = open(&write_xlsx(s.workbook()).unwrap());
    saved.set_cell_input(0, 0, 1, "Revenue").unwrap();
    assert_eq!(resolved(&saved).series[0].name.as_deref(), Some("Revenue"));
}

#[test]
fn append_chart_preserves_all_original_anchors() {
    let mut s = open(MIXED);
    s.insert_chart(0, MergedRange::clamped(0, 0, 3, 1), ChartKind::Column)
        .unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let original = String::from_utf8(part(MIXED, "xl/drawings/drawing1.xml")).unwrap();
    let updated = String::from_utf8(part(&bytes, "xl/drawings/drawing1.xml")).unwrap();
    assert!(updated.starts_with(&original[..original.rfind("</").unwrap()]));
    assert_eq!(open(&bytes).workbook().sheets[0].charts.len(), 3);
    if let Some(dir) = std::env::var_os("JADAWEL_CHART_SAMPLES") {
        std::fs::write(
            std::path::Path::new(&dir).join("mixed-appended.xlsx"),
            &bytes,
        )
        .unwrap();
    }
}
#[test]
fn visibility_and_blank_settings_round_trip() {
    use jadawel_core::model::ChartBlanks;
    for mode in [ChartBlanks::Gap, ChartBlanks::Zero, ChartBlanks::Span] {
        let mut s = line(3);
        s.set_cell_input(0, 2, 1, "").unwrap();
        let mut book = s.workbook().clone();
        book.sheets[0].rows.entry(1).or_default().hidden = true;
        let series = &mut book.sheets[0].charts[0].series[0];
        series.plot_hidden = true;
        series.blanks = mode;
        let s = open(&write_xlsx(&book).unwrap());
        let plot = resolved(&s);
        let series = &plot.series[0];
        assert_eq!(series.cached_values, [10., 0., 30.]);
        assert_eq!(series.blanks, mode);
        assert_eq!(series.missing.contains(&1), mode != ChartBlanks::Zero);
    }
}

#[test]
fn copied_drawing_uses_its_own_chart_sources() {
    let mut s = open(MIXED);
    let second = s.copy_sheet(0, Some("Other")).unwrap();
    s.set_cell_input(second, 1, 1, "99").unwrap();
    let copy = open(&write_xlsx(s.workbook()).unwrap());
    let b = copy.workbook();
    assert_eq!(resolved(&copy).series[0].cached_values[0], 10.);
    let sheet = &b.sheets[second];
    assert_eq!(
        sheet.charts[0].resolved(b, sheet).series[0].cached_values[0],
        99.
    );
}

#[test]
fn deleting_an_earlier_sheet_does_not_reuse_a_chart_path() {
    fn append(s: &mut EditSession, value: &str) {
        let i = s.add_sheet("Next", false).unwrap();
        s.set_cell_input(i, 0, 1, "Sales").unwrap();
        s.set_cell_input(i, 1, 1, value).unwrap();
        s.set_cell_input(i, 2, 1, "12").unwrap();
        s.insert_chart(i, MergedRange::clamped(0, 0, 2, 1), ChartKind::Line)
            .unwrap();
    }
    let mut s = EditSession::new_blank(false);
    append(&mut s, "10");
    let mut s = open(&write_xlsx(s.workbook()).unwrap());
    s.delete_sheet(0).unwrap();
    s.rename_sheet(0, "Previous").unwrap();
    append(&mut s, "77");
    let reopened = open(&write_xlsx(s.workbook()).unwrap());
    for (sheet, value) in reopened.workbook().sheets.iter().zip([10., 77.]) {
        assert_eq!(sheet.charts[0].series[0].cached_values, [value, 12.]);
    }
}

#[test]
fn reference_error_text_inside_a_sheet_name_is_literal() {
    let mut s = line(3);
    s.rename_sheet(0, "Bob's Budget #REF!").unwrap();
    s.set_cell_input(0, 1, 0, "January").unwrap();
    s.set_cell_input(0, 1, 1, "89").unwrap();
    for plot in [
        resolved(&s),
        resolved(&open(&write_xlsx(s.workbook()).unwrap())),
    ] {
        assert_eq!(plot.series[0].cached_values, [89., 20., 30.]);
        assert_eq!(plot.series[0].cached_categories[0], "January");
    }
}

#[test]
fn worksheet_keeps_its_drawing_relationship_id() {
    fn id(bytes: &[u8]) -> String {
        let xml = String::from_utf8(part(bytes, "xl/worksheets/sheet1.xml")).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let drawing = doc
            .descendants()
            .find(|n| n.has_tag_name("drawing"))
            .unwrap();
        drawing
            .attribute((
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
                "id",
            ))
            .unwrap()
            .to_owned()
    }
    let saved = write_xlsx(open(MIXED).workbook()).unwrap();
    assert_eq!(id(MIXED), id(&saved));
    assert_eq!(
        id(&saved),
        id(&write_xlsx(open(&saved).workbook()).unwrap())
    );
}
