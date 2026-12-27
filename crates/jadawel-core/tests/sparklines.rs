// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    layout::{DisplayCommand, GridLayout, Viewport},
    sparkline::{Kind, Style},
    write_xlsx, EditSession, MetricTextMeasurer, SecurityLimits,
};

fn draw(s: &EditSession) -> Vec<DisplayCommand> {
    let wb = s.workbook();
    let sheet = &wb.sheets[0];
    GridLayout::for_sheet(sheet)
        .build_display_list(wb, sheet, &Viewport::default(), &MetricTextMeasurer)
        .commands
}
fn reload(s: &EditSession) -> EditSession {
    EditSession::open(
        &write_xlsx(s.workbook()).unwrap(),
        Some("trend.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap()
}
#[test]
fn trends_in_empty_cells_follow_direction_and_edits() {
    for rtl in [false, true] {
        let mut s = EditSession::new_blank(rtl);
        for (c, n) in ["-1", "3", "2"].iter().enumerate() {
            s.set_cell_input(0, 0, c as u32, n).unwrap();
        }
        let mut style = Style::default();
        s.set_sparklines(0, (0, 3), "A1:C1", style.clone()).unwrap();
        let segments: Vec<_> = draw(&s)
            .into_iter()
            .filter_map(|cmd| match cmd {
                DisplayCommand::SparkSegment { from, to, .. } => Some(from.0 > to.0),
                _ => None,
            })
            .collect();
        assert_eq!(segments, [rtl, rtl]);
        for kind in [Kind::Column, Kind::WinLoss] {
            style.kind = kind;
            s.set_sparklines(0, (0, 3), "A1:C1", style.clone()).unwrap();
            let heights: Vec<_> = draw(&s)
                .into_iter()
                .filter_map(|cmd| match cmd {
                    DisplayCommand::FillRect { rect, color } if color == style.series => {
                        Some(rect.h)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(heights.len(), 3);
            assert_eq!(
                (heights[0] - heights[1]).abs() < 0.01,
                kind == Kind::WinLoss
            );
        }
        assert!(s.undo());
        assert_eq!(
            s.workbook().sheets[0].sparklines[0].style.kind,
            Kind::Column
        );
        assert!(s.redo());
        let mut reopened = reload(&s);
        assert_eq!(
            reopened.workbook().sheets[0].sparklines,
            s.workbook().sheets[0].sparklines
        );
        reopened.clear_sparkline(0, (0, 3)).unwrap();
        assert!(reload(&reopened).workbook().sheets[0].sparklines.is_empty());
        assert!(reopened.undo());
        assert!(reopened.redo());
    }
}
#[test]
fn grouped_markers_survive_editing_an_existing_file() {
    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, "Q '1' & A").unwrap();
    let style = Style {
        markers: [true; 6],
        shared_min: true,
        shared_max: true,
        weight: 2.5,
        rtl: true,
        ..Style::default()
    };
    s.set_sparklines(0, (0, 3), "A1:C2", style.clone()).unwrap();
    let mut s = reload(&s);
    assert_eq!(s.workbook().sheets[0].sparklines[0].style, style);
    s.clear_sparkline(0, (1, 3)).unwrap();
    let s = reload(&s);
    let groups = &s.workbook().sheets[0].sparklines;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].items.len(), 1);
}

mod package;

#[test]
fn excel_group_uses_one_scale_and_replaces_only_its_extension() {
    use package::{Package, SALES};
    let xml = r#"<autoFilter ref="A1:B10"/><extLst><ext uri="{05C60535-1F16-4fd2-B633-F4F36F0B64E0}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:sparklineGroup rightToLeft="1" minAxisType="group" maxAxisType="group" high="1" lineWeight="1.5"><x14:colorHigh rgb="FF123456"/><x14:sparklines><x14:sparkline><xm:f>Sales!A1:B1</xm:f><xm:sqref>D1</xm:sqref></x14:sparkline><x14:sparkline><xm:f>Sales!A2:B2</xm:f><xm:sqref>D2</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext></extLst>"#;
    let input = Package::new().after(SALES, "</sheetData>", xml);
    let mut s = EditSession::open(
        &input.bytes(),
        Some("excel.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let mut heights = Vec::new();
    let mut marks = 0;
    for cmd in draw(&s) {
        match cmd {
            DisplayCommand::SparkSegment {
                from, to, width, ..
            } => {
                assert!(from.0 > to.0);
                assert_eq!(width, 2.);
                heights.push(from.1 - to.1);
            }
            DisplayCommand::FillRect { color, .. }
                if color == jadawel_core::model::Color::rgb(18, 52, 86) =>
            {
                marks += 1
            }
            _ => {}
        }
    }
    assert_eq!(marks, 2);
    assert_eq!(heights.len(), 2);
    assert!((heights[0] * 2. - heights[1]).abs() < 0.01);
    s.clear_sparkline(0, (1, 3)).unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    let saved = Package::read(&bytes);
    let sheet = saved.text(SALES);
    assert_eq!(sheet.matches("<x14:sparklineGroups").count(), 1);
    assert!(sheet.contains("<autoFilter"));
    assert!(!sheet.contains(">D2</xm:sqref>"));
}

#[test]
fn ods_warns_about_new_sparklines() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let mut session = EditSession::new_blank(true);
    session
        .set_sparklines(0, (0, 3), "A1:C1", Style::default())
        .unwrap();
    assert!(ods_omissions(session.workbook()).contains(&LossKind::Sparklines));
    session.clear_sparkline(0, (0, 3)).unwrap();
    assert!(!ods_omissions(session.workbook()).contains(&LossKind::Sparklines));
}
