// SPDX-License-Identifier: MPL-2.0
use jadawel_core::{
    layout::{DisplayCommand, GridLayout, Viewport},
    sparkline::{Blanks, Kind, Style},
    write_fods, write_ods, write_xlsx, EditSession, MetricTextMeasurer, SecurityLimits,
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
fn an_open_document_keeps_sparklines() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let mut session = numbers(&["-1", "3", "2"]);
    session.rename_sheet(0, "Q '1' & A").unwrap();
    session.add_sheet("Two", false).unwrap();
    let plain = Style::default();
    session.set_sparklines(0, (0, 3), "A1:C1", plain).unwrap();
    session.set_sparklines(0, (3, 3), "A1:C2", rich()).unwrap();
    // On another sheet than its numbers.
    let away = Style {
        kind: Kind::WinLoss,
        ..Style::default()
    };
    session
        .set_sparklines(1, (0, 0), "'Q ''1'' & A'!A1:C1", away)
        .unwrap();
    let lost = |s: &EditSession| ods_omissions(s.workbook()).contains(&LossKind::Sparklines);
    assert!(!lost(&session));
    for (name, bytes) in [
        ("a.ods", write_ods(session.workbook()).unwrap()),
        ("a.fods", write_fods(session.workbook()).unwrap()),
    ] {
        let read = EditSession::open(&bytes, Some(name), &SecurityLimits::default()).unwrap();
        for (new, old) in read
            .workbook()
            .sheets
            .iter()
            .zip(&session.workbook().sheets)
        {
            assert_eq!(new.sparklines, old.sparklines, "{name}");
        }
        assert!(!lost(&read));
        // And from there to an Excel file.
        let excel = reload(&read);
        assert_eq!(
            excel.workbook().sheets[0].sparklines,
            session.workbook().sheets[0].sparklines
        );
    }
    session.clear_sparkline(0, (0, 3)).unwrap();
    assert!(!lost(&session));
}

fn numbers(row: &[&str]) -> EditSession {
    let mut s = EditSession::new_blank(false);
    for (c, n) in row.iter().enumerate() {
        s.set_cell_input(0, 0, c as u32, n).unwrap();
    }
    s
}

/// A style with another choice for everything.
fn rich() -> Style {
    use jadawel_core::model::Color;
    Style {
        kind: Kind::Column,
        series: Color::rgb(1, 2, 3),
        weight: 2.25,
        rtl: true,
        shared_min: true,
        shared_max: false,
        min: None,
        max: Some(12.5),
        blanks: Blanks::Span,
        shows_hidden: true,
        shows_axis: true,
        axis: Color::rgb(4, 5, 6),
        dates: Some("'Q ''1'' & A'!A9:C9".into()),
        markers: [true, false, true, false, true, false],
        colors: [10, 20, 30, 40, 50, 60].map(|n| Color::rgb(n, n, n)),
    }
}

#[test]
fn every_option_of_a_group_survives_an_excel_file() {
    let mut s = numbers(&["-1", "3", "2"]);
    s.rename_sheet(0, "Q '1' & A").unwrap();
    s.set_sparklines(0, (0, 3), "A1:C1", rich()).unwrap();
    let bytes = write_xlsx(s.workbook()).unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sparkline-options.xlsx"), &bytes).unwrap();
    }
    let read = reload(&s);
    let groups = &read.workbook().sheets[0].sparklines;
    assert_eq!(groups[0].style, rich());
    // Its dates go along with their cells.
    let mut s = read;
    s.insert_rows(0, 5, 2).unwrap();
    let style = &s.workbook().sheets[0].sparklines[0].style;
    assert_eq!(style.dates.as_deref(), Some("'Q ''1'' & A'!A11:C11"));
    assert!(s.undo());
    // An end of the axis that is no number, or not in order, changes nothing.
    for (min, max) in [(Some(5.), Some(5.)), (Some(f64::NAN), None)] {
        let style = Style {
            min,
            max,
            ..Style::default()
        };
        assert!(s.set_sparklines(0, (0, 3), "A1:C1", style).is_err());
    }
}

/// Where a line starts and where it ends.
type Segment = ((f32, f32), (f32, f32));

fn lines(s: &EditSession) -> Vec<Segment> {
    let segments = draw(s).into_iter().filter_map(|cmd| match cmd {
        DisplayCommand::SparkSegment { from, to, .. } => Some((from, to)),
        _ => None,
    });
    segments.collect()
}

#[test]
fn blanks_hidden_cells_dates_and_ends_change_the_line() {
    let with = |s: &mut EditSession, style: Style| {
        s.set_sparklines(0, (0, 5), "A1:D1", style).unwrap();
        lines(s)
    };
    // The third cell is empty.
    let mut s = numbers(&["1", "2", "", "4"]);
    let blanks = |blanks| Style {
        blanks,
        ..Style::default()
    };
    assert_eq!(with(&mut s, blanks(Blanks::Gap)).len(), 1);
    assert_eq!(with(&mut s, blanks(Blanks::Zero)).len(), 3);
    let spans = with(&mut s, blanks(Blanks::Span));
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0].1, spans[1].0, "one line goes on");

    let mut s = numbers(&["1", "2", "3", "4"]);
    assert_eq!(with(&mut s, Style::default()).len(), 3);
    s.hide_cols(0, 1..=1).unwrap();
    assert_eq!(with(&mut s, Style::default()).len(), 2);
    let all = Style {
        shows_hidden: true,
        ..Style::default()
    };
    assert_eq!(with(&mut s, all).len(), 3);

    // The last day is far from the others.
    let mut s = numbers(&["1", "2", "3", "4"]);
    for (c, day) in ["1", "2", "3", "11"].iter().enumerate() {
        s.set_cell_input(0, 5, c as u32, day).unwrap();
    }
    let even = with(&mut s, Style::default());
    let wide = |line: &Segment| line.1 .0 - line.0 .0;
    assert!((wide(&even[0]) - wide(&even[2])).abs() < 0.01);
    let dated = Style {
        dates: Some("Sheet1!A6:D6".into()),
        ..Style::default()
    };
    let dated = with(&mut s, dated);
    assert!((wide(&dated[0]) * 8. - wide(&dated[2])).abs() < 0.05);

    // A higher end of the axis makes the same line flatter.
    let high = Style {
        min: Some(0.),
        max: Some(100.),
        ..Style::default()
    };
    let high = with(&mut s, high);
    let rise = |lines: &[Segment]| (lines[2].1 .1 - lines[0].0 .1).abs();
    assert!(rise(&high) * 10. < rise(&even));
}
