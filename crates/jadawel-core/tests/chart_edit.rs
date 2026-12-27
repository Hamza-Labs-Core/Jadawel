// SPDX-License-Identifier: MPL-2.0
//! Charts that are moved, copied, deleted and changed, in files of Excel and in new ones.
use jadawel_core::{
    chart_edit::*,
    chart_look::LegendPlace,
    layout::GridLayout,
    model::{ChartKind, Color, MergedRange},
    write_xlsx, EditSession, SecurityLimits,
};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use ChartChange as C;

const ONE: &[u8] = include_bytes!("fixtures/existing-chart.xlsx");
const CHART: &str = "xl/charts/chart1.xml";
const DRAWING: &str = "xl/drawings/drawing1.xml";

type Parts = BTreeMap<String, Vec<u8>>;

fn unpack(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = Parts::new();
    for at in 0..zip.len() {
        let mut entry = zip.by_index(at).unwrap();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        let name = entry.name().unwrap().into_owned();
        parts.insert(name, data);
    }
    parts
}

fn text(parts: &Parts, name: &str) -> String {
    String::from_utf8(parts[name].clone()).unwrap()
}

/// The workbook with other text in one of its files.
fn with(name: &str, change: impl FnOnce(String) -> String) -> Vec<u8> {
    with_part(ONE, name, change)
}

fn with_part(source: &[u8], name: &str, change: impl FnOnce(String) -> String) -> Vec<u8> {
    let mut parts = unpack(source);
    let new = change(text(&parts, name));
    parts.insert(name.into(), new.into_bytes());
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in &parts {
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file(name.as_str(), options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("book.xlsx"), &SecurityLimits::default()).unwrap()
}

fn info(session: &EditSession) -> ChartInfo {
    session.chart_info(0, 0).unwrap()
}

fn change(session: &mut EditSession, what: &ChartChange) -> Result<(), String> {
    let result = session.change_chart(0, 0, what);
    result.map_err(|error| error.to_string())
}

fn place(session: &EditSession, chart: usize) -> [f64; 4] {
    let sheet = &session.workbook().sheets[0];
    GridLayout::for_sheet(sheet).place_of(&sheet.charts[chart].anchor)
}

fn assert_near(one: [f64; 4], other: [f64; 4]) {
    let is_near = one.iter().zip(other).all(|(a, b)| (a - b).abs() < 0.6);
    assert!(is_near, "{one:?} {other:?}");
}

/// Settings that nothing in the app knows, in many places of the chart.
const UNKNOWN: [&str; 6] = [
    r#"<roundedCorners val="1"/>"#,
    r#"<style val="11"/>"#,
    r#"<trendline><trendlineType val="linear"/><dispRSqr val="1"/><dispEq val="0"/></trendline>"#,
    r#"<lblOffset val="100"/>"#,
    r#"<extLst><ext uri="{0AA00000-0000-4000-8000-000000000001}"/></extLst>"#,
    r#"<printSettings><headerFooter/></printSettings>"#,
];

fn with_unknown() -> Vec<u8> {
    with(CHART, |xml| {
        let xml = xml
            .replace("<style ", &format!("{}<style ", UNKNOWN[0]))
            .replace("<cat>", &format!("{}<cat>", UNKNOWN[2]))
            .replace("</chart>", &format!("{}</chart>", UNKNOWN[4]))
            .replace("</chartSpace>", &format!("{}</chartSpace>", UNKNOWN[5]));
        assert!(UNKNOWN.iter().all(|setting| xml.contains(setting)));
        xml
    })
}

/// Excel calls a chart damaged whose elements are in another order than in the standard.
fn assert_in_order(xml: &str) {
    const AXIS: &str = "axId scaling delete axPos majorGridlines minorGridlines title numFmt \
        majorTickMark minorTickMark tickLblPos spPr txPr crossAx crosses crossesAt crossBetween \
        auto lblAlgn lblOffset tickLblSkip tickMarkSkip noMultiLvlLbl majorUnit minorUnit \
        dispUnits extLst";
    let orders = [
        (
            "chart",
            "title autoTitleDeleted pivotFmts view3D floor sideWall backWall plotArea legend \
             plotVisOnly dispBlanksAs extLst",
        ),
        ("title", "tx layout overlay spPr txPr extLst"),
        (
            "legend",
            "legendPos legendEntry layout overlay spPr txPr extLst",
        ),
        ("catAx", AXIS),
        ("valAx", AXIS),
        ("scaling", "logBase orientation max min extLst"),
        (
            "dPt",
            "idx invertIfNegative marker bubble3D explosion spPr pictureOptions extLst",
        ),
        (
            "dLbls",
            "dLbl delete numFmt spPr txPr dLblPos showLegendKey showVal showCatName showSerName \
             showPercent showBubbleSize separator showLeaderLines leaderLines extLst",
        ),
        (
            "barChart",
            "barDir grouping varyColors ser dLbls gapWidth overlap serLines axId extLst",
        ),
        (
            "lineChart",
            "grouping varyColors ser dLbls dropLines hiLowLines upDownBars marker smooth axId \
             extLst",
        ),
        (
            "areaChart",
            "grouping varyColors ser dLbls dropLines axId extLst",
        ),
        ("pieChart", "varyColors ser dLbls firstSliceAng extLst"),
    ];
    let series = [
        (
            "barChart",
            "idx order tx spPr invertIfNegative pictureOptions dPt dLbls trendline errBars cat \
             val shape extLst",
        ),
        (
            "lineChart",
            "idx order tx spPr marker dPt dLbls trendline errBars cat val smooth extLst",
        ),
        (
            "areaChart",
            "idx order tx spPr pictureOptions dPt dLbls trendline errBars cat val extLst",
        ),
        (
            "pieChart",
            "idx order tx spPr explosion dPt dLbls cat val extLst",
        ),
    ];
    let doc = roxmltree::Document::parse(xml).unwrap();
    let is_chart = |node: &roxmltree::Node<'_, '_>| {
        node.tag_name().namespace()
            == Some("http://schemas.openxmlformats.org/drawingml/2006/chart")
    };
    for node in doc.descendants().filter(is_chart) {
        let name = node.tag_name().name();
        let order = match name {
            "ser" => {
                let group = node.parent().unwrap().tag_name().name();
                series.iter().find(|(kind, _)| *kind == group)
            }
            _ => orders.iter().find(|(parent, _)| *parent == name),
        };
        let Some((_, order)) = order else { continue };
        let children = node.children().filter(|n| n.is_element());
        let ranks: Vec<usize> = children
            .map(|child| {
                let child = child.tag_name().name();
                let at = order.split_whitespace().position(|name| name == child);
                at.unwrap_or_else(|| panic!("{child} in {name}: {xml}"))
            })
            .collect();
        assert!(ranks.is_sorted(), "{name} {ranks:?}: {xml}");
    }
}

/// Save it, read it again, and check that the chart is still the same one.
fn saved(session: &EditSession) -> (EditSession, Parts) {
    let bytes = write_xlsx(session.workbook()).unwrap();
    let again = open(&bytes);
    for (at, _) in session.workbook().sheets[0].charts.iter().enumerate() {
        assert_eq!(again.chart_info(0, at), session.chart_info(0, at));
        assert_near(place(&again, at), place(session, at));
    }
    let parts = unpack(&bytes);
    for name in parts.keys().filter(|n| n.starts_with("xl/charts/chart")) {
        assert_in_order(&text(&parts, name));
    }
    (again, parts)
}

#[test]
fn a_chart_of_excel_is_described_with_its_cells() {
    let chart = info(&open(ONE));
    assert_eq!(chart.kind, ChartKind::Column);
    assert_eq!(chart.title.as_deref(), Some("Sales & returns"));
    assert_eq!(chart.range.as_deref(), Some("A1:B4"));
    assert!(!chart.in_rows && chart.changeable.data && chart.changeable.axes);
    assert_eq!(chart.categories, "A2:A4");
    let series = &chart.series[0];
    assert_eq!(
        (series.name.as_str(), series.name_source.as_str()),
        ("Sales", "=B1")
    );
    assert_eq!(series.values, "B2:B4");
    assert_eq!(Some(series.color), Color::from_hex("087873"));
    assert_eq!(chart.look.legend, LegendPlace::Right);
    assert_eq!(chart.look.from_right, Some(false));
}

#[test]
fn every_change_is_saved_and_leaves_unknown_settings_alone() {
    type Check = fn(&ChartInfo) -> bool;
    let some = |text: &str| Some(text.to_owned());
    let sand = Color::from_hex("C98B4B").unwrap();
    let source = with_unknown();
    let changes: Vec<(ChartChange, Check)> = vec![
        (C::Title(some("Boats <1> & 2")), |c| {
            c.title.as_deref() == Some("Boats <1> & 2")
        }),
        (C::Title(None), |c| c.title.is_none() && c.look.has_no_title),
        (C::Legend(LegendPlace::Hidden), |c| {
            c.look.legend == LegendPlace::Hidden
        }),
        (C::Legend(LegendPlace::Top), |c| {
            c.look.legend == LegendPlace::Top
        }),
        (C::Labels(true), |c| c.look.labels == Some(true)),
        (C::AxisShown(false, false), |c| {
            c.look.across.is_hidden && !c.look.up.is_hidden
        }),
        (C::AxisShown(true, false), |c| {
            c.look.up.is_hidden && !c.look.across.is_hidden
        }),
        (C::AxisTitle(false, some("Month")), |c| {
            c.look.across.title.as_deref() == Some("Month") && c.look.up.title.is_none()
        }),
        (C::AxisTitle(true, some("Tons")), |c| {
            c.look.up.title.as_deref() == Some("Tons")
                && c.title.as_deref() == Some("Sales & returns")
        }),
        (
            C::Scale {
                min: Some(-10.),
                max: Some(50.),
                step: Some(20.),
            },
            |c| (c.look.min, c.look.max, c.look.step) == (Some(-10.), Some(50.), Some(20.)),
        ),
        (C::Grid(false), |c| c.look.has_no_grid),
        (C::FromRight(true), |c| c.look.from_right == Some(true)),
        (C::Format(some("0.0\" t\"")), |c| {
            c.look.format.as_deref() == Some("0.0\" t\"")
        }),
        (C::Color(0, sand), |c| {
            Some(c.series[0].color) == Color::from_hex("C98B4B")
        }),
        (C::SeriesName(0, "Boats".into()), |c| {
            c.series[0].name == "Boats" && c.series[0].name_source == "Boats"
        }),
        (C::SeriesName(0, "=A2".into()), |c| {
            c.series[0].name == "Jan" && c.series[0].name_source == "=A2"
        }),
        (C::SeriesValues(0, "B3:B4".into()), |c| {
            c.series[0].values == "B3:B4"
        }),
        (C::Categories("B2:B4".into()), |c| c.categories == "B2:B4"),
        (C::Categories(String::new()), |c| c.categories.is_empty()),
        (
            C::Range {
                cells: "A1:B3".into(),
                in_rows: false,
            },
            |c| c.range.as_deref() == Some("A1:B3") && c.series[0].values == "B2:B3",
        ),
        (
            C::AddSeries {
                name: "Again".into(),
                values: "=Quarter!$B$2:$B$4".into(),
            },
            |c| c.series.len() == 2 && c.series[1].values == "B2:B4",
        ),
    ];
    for (what, check) in changes {
        let mut session = open(&source);
        let old = info(&session);
        change(&mut session, &what).unwrap();
        let new = info(&session);
        assert!(check(&new), "{what:?} {new:?}");
        let (again, parts) = saved(&session);
        assert!(check(&info(&again)), "{what:?}");
        let xml = text(&parts, CHART);
        for setting in UNKNOWN {
            assert!(xml.contains(setting), "{what:?} {setting}: {xml}");
        }
        assert!(session.undo());
        assert_eq!(info(&session), old, "{what:?}");
        assert!(session.redo());
        assert_eq!(info(&session), new, "{what:?}");
    }
}

/// The same chart as other apps can write it: with namespaces on elements deep inside.
fn with_names_inside() -> Vec<Vec<u8>> {
    const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
    const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    const C14: &str = "http://schemas.microsoft.com/office/drawing/2007/8/2/chart";
    const C16: &str = "http://schemas.microsoft.com/office/drawing/2014/chart";
    const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
    let labels = |names: &str| {
        format!(
            r#"<dLbls{names}><!-- 1 > 0 --><showLegendKey val="0"/><showVal val="1"/><showCatName val="0"/><showSerName val="0"/><showPercent val="0"/><showBubbleSize val="0"/></dLbls>"#
        )
    };
    let extra = r#"<extLst><ext uri="{C3380CC4-5D6E-409C-BE32-E72D297353CC}"><c16:uniqueId val="{00000000-0000-4000-8000-000000000001}"/></ext></extLst>"#;
    // Each element says again what the prefixes are.
    let again = |xml: String| {
        let names = format!(r#" xmlns:c="{C}" xmlns:a="{A}" xmlns:c16="{C16}""#);
        xml.replace("<cat>", &format!("{}<cat{names}>", labels(&names)))
            .replace("<order ", &format!("<order{names} "))
            .replace("<axId ", &format!("<axId\n xmlns:c = '{C}' "))
            .replace(
                "</ser>",
                &format!(
                    "{}</ser>",
                    extra.replace("<extLst", &format!("<extLst{names}"))
                ),
            )
    };
    // Only the group of the series does, and other elements have none.
    let once = |xml: String| {
        let names = format!(r#" xmlns="{C}" xmlns:c14="{C14}" xmlns:c16="{C16}" xmlns:mc="{MC}""#);
        let (before, rest) = xml.split_once("<barChart>").unwrap();
        let (group, after) = rest.split_once("</barChart>").unwrap();
        let group = group
            .replace("<cat>", &format!("{}<cat>", labels("")))
            .replace("</ser>", &format!("{extra}</ser>"));
        let prefixed = |xml: &str| {
            let xml = xml.replace("</", "\0").replace("<a:", "\u{1}");
            let xml = xml.replace('<', "<x:").replace("\0a:", "\u{2}");
            let xml = xml.replace('\0', "</x:").replace('\u{1}', "<a:");
            xml.replace('\u{2}', "</a:")
        };
        let before = prefixed(before).replace("xmlns=", "xmlns:x=");
        format!(
            "{before}<barChart{names}>{group}</barChart>{}",
            prefixed(after)
        )
    };
    vec![with(CHART, again), with(CHART, once)]
}

#[test]
fn a_chart_with_namespaces_deep_inside_can_be_changed() {
    let sand = Color::from_hex("C98B4B").unwrap();
    for source in with_names_inside() {
        let mut session = open(&source);
        let old = info(&session);
        assert!(old.changeable.data && old.changeable.axes);
        let added = C::AddSeries {
            name: "Again".into(),
            values: "=Quarter!$B$2:$B$4".into(),
        };
        for what in [
            added,
            C::Kind(ChartKind::Line),
            C::Color(0, sand),
            C::Labels(true),
            C::Kind(ChartKind::Area),
            C::Title(Some("Other".into())),
            C::Kind(ChartKind::Column),
            C::Kind(ChartKind::Pie),
            C::Kind(ChartKind::Line),
        ] {
            change(&mut session, &what).unwrap_or_else(|error| panic!("{what:?}: {error}"));
            let (again, parts) = saved(&session);
            let xml = text(&parts, CHART);
            roxmltree::Document::parse(&xml).unwrap_or_else(|error| panic!("{what:?}: {error}"));
            assert_eq!(info(&again), info(&session), "{what:?}");
            assert!(xml.contains("c16:uniqueId"), "{what:?}: {xml}");
        }
        assert_eq!(info(&session).series.len(), old.series.len() + 1);
    }
}

#[test]
fn another_kind_keeps_the_series_their_colors_and_the_axes() {
    let mut session = open(&with_unknown());
    let scale = C::Scale {
        min: Some(0.),
        max: None,
        step: None,
    };
    change(&mut session, &scale).unwrap();
    change(&mut session, &C::Labels(true)).unwrap();
    let old = info(&session);
    for kind in [ChartKind::Line, ChartKind::Area, ChartKind::Column] {
        change(&mut session, &C::Kind(kind)).unwrap();
        let new = info(&session);
        assert_eq!((new.kind, &new.series), (kind, &old.series));
        assert_eq!(new.look, old.look, "{kind:?}");
        let (_, parts) = saved(&session);
        for setting in UNKNOWN {
            assert!(text(&parts, CHART).contains(setting), "{kind:?} {setting}");
        }
    }
    change(&mut session, &C::Kind(ChartKind::Pie)).unwrap();
    let pie = info(&session);
    assert!(pie.changeable.data && !pie.changeable.axes);
    let names: Vec<_> = pie.slices.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Jan", "Feb", "Mar"]);
    assert_eq!(pie.look.labels, Some(true));
    let sand = Color::from_hex("C98B4B").unwrap();
    change(&mut session, &C::Color(1, sand)).unwrap();
    let pie = info(&session);
    assert_eq!(pie.slices[1].1, sand);
    assert_ne!(pie.slices[0].1, sand);
    let error = change(&mut session, &C::Grid(false)).unwrap_err();
    assert!(error.contains(CHART_FIXED_MESSAGE));
    saved(&session);
    change(&mut session, &C::Kind(ChartKind::Column)).unwrap();
    assert!(info(&session).changeable.axes);
    assert_eq!(info(&session).series[0].values, "B2:B4");
    saved(&session);
}

/// Three months of two goods, with a chart that was just made.
fn goods(rtl: bool) -> EditSession {
    let mut session = EditSession::new_blank(rtl);
    let rows = [
        ["Month", "Dates", "Figs"],
        ["Jan", "10", "15"],
        ["Feb", "20", "25"],
        ["Mar", "30", "35"],
    ];
    for (row, cells) in (0..).zip(rows) {
        for (col, cell) in (0..).zip(cells) {
            session.set_cell_input(0, row, col, cell).unwrap();
        }
    }
    let cells = MergedRange::clamped(0, 0, 3, 2);
    session.insert_chart(0, cells, ChartKind::Column).unwrap();
    session
}

fn values(session: &EditSession) -> Vec<(String, String)> {
    let series = info(session).series.into_iter();
    series.map(|s| (s.name, s.values)).collect()
}

#[test]
fn series_are_added_moved_removed_and_turned() {
    let mut session = goods(false);
    let two = |a: (&str, &str), b: (&str, &str)| {
        [a, b].map(|(name, cells)| (name.to_owned(), cells.to_owned()))
    };
    let (dates, figs) = (("Dates", "B2:B4"), ("Figs", "C2:C4"));
    assert_eq!(values(&session), two(dates, figs));
    let colors = |session: &EditSession| -> Vec<Color> {
        info(session).series.iter().map(|s| s.color).collect()
    };
    let old = colors(&session);
    change(&mut session, &C::SwapSeries(0)).unwrap();
    assert_eq!(values(&session), two(figs, dates));
    // The color goes with the series.
    assert_eq!(colors(&session), [old[1], old[0]]);
    saved(&session);
    change(&mut session, &C::RemoveSeries(0)).unwrap();
    assert_eq!(values(&session), [("Dates".to_owned(), "B2:B4".to_owned())]);
    let error = change(&mut session, &C::RemoveSeries(0)).unwrap_err();
    assert!(error.contains(CHART_LAST_SERIES_MESSAGE));
    let figs_again = C::AddSeries {
        name: "=C1".into(),
        values: "C2:C4".into(),
    };
    change(&mut session, &figs_again).unwrap();
    assert_eq!(values(&session), two(dates, figs));
    saved(&session);
    let turned = C::Range {
        cells: "A1:C4".into(),
        in_rows: true,
    };
    change(&mut session, &turned).unwrap();
    let chart = info(&session);
    assert!(chart.in_rows);
    assert_eq!(chart.range.as_deref(), Some("A1:C4"));
    assert_eq!(chart.categories, "B1:C1");
    let rows = [("Jan", "B2:C2"), ("Feb", "B3:C3"), ("Mar", "B4:C4")];
    let rows = rows.map(|(name, cells)| (name.to_owned(), cells.to_owned()));
    assert_eq!(values(&session), rows);
    let (mut again, _) = saved(&session);
    // The series still are about the cells.
    again.set_cell_input(0, 1, 1, "77").unwrap();
    let sheet = &again.workbook().sheets[0];
    let shown = sheet.charts[0].resolved(again.workbook(), sheet);
    assert_eq!(shown.series[0].cached_values, [77., 15.]);
}

#[test]
fn what_cannot_be_drawn_is_refused_and_changes_nothing() {
    let mut session = goods(false);
    let old = info(&session);
    let scale = |min, max, step| C::Scale { min, max, step };
    let range = |cells: &str| C::Range {
        cells: cells.into(),
        in_rows: false,
    };
    let refused = [
        (scale(Some(5.), Some(5.), None), CHART_SCALE_MESSAGE),
        (scale(None, None, Some(0.)), CHART_SCALE_MESSAGE),
        (scale(None, None, Some(0.0001)), CHART_SCALE_MESSAGE),
        (scale(Some(f64::NAN), None, None), CHART_SCALE_MESSAGE),
        (range("A1:A4"), CHART_RANGE_MESSAGE),
        (range("H1:J9"), CHART_RANGE_MESSAGE),
        (range("cells"), CHART_RANGE_MESSAGE),
        (C::SeriesValues(0, "A2:A4".into()), CHART_CELLS_MESSAGE),
        (C::SeriesValues(0, "B2:C4".into()), CHART_CELLS_MESSAGE),
        (C::SeriesValues(0, String::new()), CHART_CELLS_MESSAGE),
        (C::SeriesValues(9, "B2:B4".into()), CHART_GONE_MESSAGE),
        (C::Categories("A1:B4".into()), CHART_LABELS_MESSAGE),
        (C::Kind(ChartKind::Unknown), CHART_FIXED_MESSAGE),
    ];
    for (what, message) in refused {
        let error = change(&mut session, &what).unwrap_err();
        assert!(error.contains(message), "{what:?} {error}");
        assert_eq!(info(&session), old, "{what:?}");
    }
    session.set_cell_input(0, 1, 1, "-10").unwrap();
    let error = change(&mut session, &C::Kind(ChartKind::Pie)).unwrap_err();
    assert!(error.contains(CHART_NEGATIVE_MESSAGE));
    // The chart was not touched, so there is nothing of it to undo.
    assert!(session.undo());
    assert_eq!(info(&session), old);
    assert!(session.delete_chart(0, 1).is_err());
    assert!(session.place_chart(0, 1, [0., 0., 99., 99.]).is_err());
    assert!(session.place_chart(0, 0, [f64::NAN, 0., 99., 99.]).is_err());
}

const FROM: &str = "<from><col>2</col><colOff>0</colOff><row>5</row><rowOff>0</rowOff></from>";
const EXT: &str = r#"<ext cx="5400000" cy="2700000"/>"#;

#[test]
fn a_chart_goes_where_it_is_put_in_every_kind_of_anchor() {
    let to = "<to><col>7</col><colOff>9525</colOff><row>14</row><rowOff>0</rowOff></to>";
    let anchors = [
        ("oneCellAnchor", format!("{FROM}{EXT}")),
        ("twoCellAnchor", format!("{FROM}{to}")),
        (
            "absoluteAnchor",
            format!(r#"<pos x="952500" y="952500"/>{EXT}"#),
        ),
    ];
    for (anchor, edges) in anchors {
        let source = with(DRAWING, |xml| {
            let old = format!("{FROM}{EXT}");
            assert!(xml.contains(&old));
            xml.replace(&old, &edges).replace("oneCellAnchor", anchor)
        });
        let mut session = open(&source);
        let old = place(&session, 0);
        for to in [
            [333., 77., 410., 222.],
            [0., 0., 64., 40.],
            [5000., 9000., 300., 200.],
        ] {
            session.place_chart(0, 0, to).unwrap();
            assert_near(place(&session, 0), to);
            let (_, parts) = saved(&session);
            let xml = text(&parts, DRAWING);
            assert!(xml.contains(&format!("<{anchor}")), "{xml}");
            assert!(xml.contains("Chart 1"));
        }
        // No smaller than what can still be taken with the pointer.
        session.place_chart(0, 0, [-50., -50., 1., 1.]).unwrap();
        assert_near(place(&session, 0), [0., 0., 32., 32.]);
        for _ in 0..4 {
            assert!(session.undo());
        }
        assert_near(place(&session, 0), old);
    }
}

#[test]
fn a_deleted_chart_leaves_nothing_in_the_file() {
    let mut session = open(ONE);
    let old = info(&session);
    session.delete_chart(0, 0).unwrap();
    let (again, parts) = saved(&session);
    assert!(again.workbook().sheets[0].charts.is_empty());
    assert!(parts.keys().all(|name| !name.contains("charts/")));
    assert!(!text(&parts, "[Content_Types].xml").contains("chart1"));
    assert!(session.undo());
    assert_eq!(info(&session), old);
    let (_, parts) = saved(&session);
    assert!(parts.contains_key(CHART));
    // Of two new ones, the other one stays.
    let mut session = goods(true);
    let cells = MergedRange::clamped(0, 0, 3, 1);
    session.insert_chart(0, cells, ChartKind::Line).unwrap();
    session.delete_chart(0, 0).unwrap();
    let (again, _) = saved(&session);
    assert_eq!(again.workbook().sheets[0].charts.len(), 1);
    assert_eq!(info(&again).kind, ChartKind::Line);
}

#[test]
fn a_copy_is_a_chart_of_its_own() {
    let mut session = open(&with_unknown());
    let [x, y, w, h] = place(&session, 0);
    let copy = session.copy_chart(0, 0, (w, h)).unwrap();
    assert!(copy.fits(&session));
    let number = session.paste_chart(0, &copy, (x + 20., y + 20.)).unwrap();
    assert_eq!(number, 1);
    assert_near(place(&session, 1), [x + 20., y + 20., w, h]);
    assert_eq!(session.chart_info(0, 1), session.chart_info(0, 0));
    let title = C::Title(Some("Copy".into()));
    session.change_chart(0, 1, &title).unwrap();
    assert_eq!(info(&session).title.as_deref(), Some("Sales & returns"));
    let (again, parts) = saved(&session);
    assert_eq!(
        again.chart_info(0, 1).unwrap().title.as_deref(),
        Some("Copy")
    );
    let charts = parts.keys().filter(|n| n.starts_with("xl/charts/chart"));
    assert_eq!(charts.clone().count(), 2);
    for chart in charts {
        for setting in UNKNOWN {
            assert!(text(&parts, chart).contains(setting), "{chart} {setting}");
        }
    }
    // Each object of a drawing has a number of its own.
    let drawing = text(&parts, DRAWING);
    let doc = roxmltree::Document::parse(&drawing).unwrap();
    let ids: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "cNvPr")
        .map(|n| n.attribute("id").unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    // After a row went in, the copy would be about other cells.
    session.insert_rows(0, 0, 1).unwrap();
    assert!(!copy.fits(&session));
}

#[test]
fn a_new_chart_on_an_arabic_sheet_starts_from_the_right_and_can_turn() {
    let mut session = goods(true);
    assert_eq!(info(&session).look.from_right, None);
    let title = C::AxisTitle(true, Some("بالطن".into()));
    change(&mut session, &title).unwrap();
    // Now the file says it, for Excel too.
    assert_eq!(info(&session).look.from_right, Some(true));
    let digits = "[$-2000401]#,##0";
    change(&mut session, &C::Format(Some(digits.into()))).unwrap();
    let (mut again, parts) = saved(&session);
    let chart = info(&again);
    assert_eq!(chart.look.format.as_deref(), Some(digits));
    assert_eq!(chart.look.up.title.as_deref(), Some("بالطن"));
    let path = parts.keys().find(|n| n.starts_with("xl/charts/chart"));
    let xml = text(&parts, path.unwrap());
    assert!(xml.contains(r#"<c:orientation val="maxMin"/>"#), "{xml}");
    change(&mut again, &C::FromRight(false)).unwrap();
    assert_eq!(info(&again).look.from_right, Some(false));
    saved(&again);
}

#[test]
fn a_deleted_title_stays_away_and_a_name_in_a_cell_is_one() {
    let title = |xml: &str| {
        let (start, end) = (xml.find("<title>").unwrap(), xml.find("</title>").unwrap());
        start..end + "</title>".len()
    };
    let source = with(CHART, |mut xml| {
        xml.replace_range(title(&xml), "");
        xml
    });
    // The file has the cell with the name, but no copy of its text.
    let mut session = open(&source);
    assert_eq!(info(&session).title.as_deref(), Some("Sales"));
    session.set_cell_input(0, 0, 1, "Tons").unwrap();
    assert_eq!(info(&session).title.as_deref(), Some("Tons"));
    change(&mut session, &C::Title(None)).unwrap();
    assert_eq!(info(&session).title, None);
    session.set_cell_input(0, 0, 1, "Boxes").unwrap();
    assert_eq!(info(&session).title, None);
    let sheet = &session.workbook().sheets[0];
    let shown = sheet.charts[0].resolved(session.workbook(), sheet);
    assert_eq!(shown.title, None);
    saved(&session);
}

#[test]
fn other_values_leave_the_categories_as_they_are() {
    const OLD: &str = "<cat><numRef><f>'Quarter'!$A$2:$A$4</f></numRef></cat>";
    let dates = r#"<cat><numRef><f>Quarter!$A$2:$A$4</f><numCache><formatCode>mmm</formatCode><ptCount val="3"/><pt idx="0"><v>46000</v></pt></numCache></numRef></cat>"#;
    let levels = r#"<cat><multiLvlStrRef><f>Quarter!$A$2:$B$4</f><multiLvlStrCache><ptCount val="3"/><lvl><pt idx="0"><v>Jan</v></pt></lvl><lvl><pt idx="0"><v>2026</v></pt></lvl></multiLvlStrCache></multiLvlStrRef></cat>"#;
    for cat in [OLD, dates, levels] {
        let source = with(CHART, |xml| {
            assert!(xml.contains(OLD));
            xml.replace(OLD, cat)
        });
        let mut session = open(&source);
        change(&mut session, &C::SeriesValues(0, "B3:B4".into())).unwrap();
        assert_eq!(info(&session).series[0].values, "B3:B4");
        let (_, parts) = saved(&session);
        let xml = text(&parts, CHART);
        assert!(xml.contains(cat), "{xml}");
        let more = C::AddSeries {
            name: "More".into(),
            values: "B2:B4".into(),
        };
        change(&mut session, &more).unwrap();
        let (_, parts) = saved(&session);
        assert_eq!(text(&parts, CHART).matches(cat).count(), 2);
        if cat == levels {
            continue;
        }
        // The same is true of a range that has the same names.
        let range = C::Range {
            cells: "A1:B4".into(),
            in_rows: false,
        };
        change(&mut session, &range).unwrap();
        let (_, parts) = saved(&session);
        let xml = text(&parts, CHART);
        assert!(xml.contains(cat), "{xml}");
    }
}

/// The chart of the file as another kind that has the same axes.
fn as_kind(xml: String, group: &str) -> String {
    let old = r#"<barDir val="col"/><grouping val="clustered"/>"#;
    assert!(xml.contains(old));
    xml.replace(old, r#"<grouping val="standard"/>"#)
        .replace(r#"<gapWidth val="150"/>"#, "")
        .replace("barChart", group)
}

#[test]
fn columns_are_not_cut_at_the_ends_of_the_axis() {
    let source = with(CHART, |xml| {
        let new = r#"<crossAx val="10"/><crossBetween val="midCat"/><majorUnit val="10"/></valAx>"#;
        let xml = as_kind(xml, "areaChart").replace(r#"<crossAx val="10"/></valAx>"#, new);
        assert!(xml.contains("midCat"));
        xml
    });
    let mut session = open(&source);
    assert_eq!(info(&session).kind, ChartKind::Area);
    change(&mut session, &C::Kind(ChartKind::Column)).unwrap();
    let (_, parts) = saved(&session);
    let xml = text(&parts, CHART);
    assert!(!xml.contains("midCat") && xml.contains(r#"val="between""#));
    // A pie has no axes that could say it.
    change(&mut session, &C::Kind(ChartKind::Pie)).unwrap();
    change(&mut session, &C::Kind(ChartKind::Column)).unwrap();
    let (_, parts) = saved(&session);
    assert!(text(&parts, CHART).contains(r#"val="between""#));
}

#[test]
fn another_kind_keeps_lines_and_labels() {
    let labels = r#"<dLbls><dLblPos val="t"/><showLegendKey val="0"/><showVal val="1"/><showCatName val="1"/><showSerName val="0"/><showPercent val="0"/><showBubbleSize val="0"/><separator>; </separator></dLbls>"#;
    let source = with(CHART, |xml| {
        let line =
            r#"<a:solidFill><a:srgbClr val="087873"/></a:solidFill><a:prstDash val="dash"/>"#;
        let xml = as_kind(xml, "lineChart")
            .replace("<a:ln ", r#"<a:ln w="50800" "#)
            .replace(r#"<a:prstDash val="solid"/>"#, line)
            .replace("<cat>", &format!("{labels}<cat>"));
        assert!(xml.contains("50800") && xml.contains(line));
        xml
    });
    let mut session = open(&source);
    for kind in [ChartKind::Area, ChartKind::Line] {
        change(&mut session, &C::Kind(kind)).unwrap();
        let (_, parts) = saved(&session);
        let xml = text(&parts, CHART);
        for kept in [r#"w="50800""#, r#"val="dash""#, "<separator>; </separator>"] {
            assert!(xml.contains(kept), "{kind:?} {kept}: {xml}");
        }
        // Each kind has other places for them.
        assert!(!xml.contains("dLblPos"));
    }
    change(&mut session, &C::Kind(ChartKind::Column)).unwrap();
    let (_, parts) = saved(&session);
    assert!(text(&parts, CHART).contains("<separator>; </separator>"));
}

#[test]
fn a_name_that_the_legend_leaves_out_goes_with_its_series() {
    let bytes = write_xlsx(goods(false).workbook()).unwrap();
    let parts = unpack(&bytes);
    let mut names = parts.keys().filter(|n| n.starts_with("xl/charts/chart"));
    let path = names.next().unwrap().as_str();
    // Nothing says "Figs" in the legend.
    let source = with_part(&bytes, path, |mut xml| {
        let at = xml.find("<c:legendPos").unwrap();
        let end = at + xml[at..].find("/>").unwrap() + 2;
        let entry = r#"<c:legendEntry><c:idx val="1"/><c:delete val="1"/></c:legendEntry>"#;
        xml.insert_str(end, entry);
        xml
    });
    let range = C::Range {
        cells: "A1:B4".into(),
        in_rows: false,
    };
    let changes: [(ChartChange, &[&str]); 5] = [
        (C::SwapSeries(0), &["0"]),
        (C::RemoveSeries(0), &["0"]),
        (C::RemoveSeries(1), &[]),
        (range, &[]),
        (C::Title(None), &["1"]),
    ];
    for (what, expected) in changes {
        let mut session = open(&source);
        change(&mut session, &what).unwrap();
        let (_, parts) = saved(&session);
        let xml = text(&parts, path);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let entries = doc
            .descendants()
            .filter(|n| n.tag_name().name() == "legendEntry");
        let found: Vec<_> = entries
            .filter_map(|n| n.first_element_child()?.attribute("val"))
            .collect();
        assert_eq!(found, expected, "{what:?}");
    }
}

/// The numbers of the entries that the legend has of its own.
fn entries(session: &EditSession, path: &str) -> Vec<String> {
    let (_, parts) = saved(session);
    let xml = text(&parts, path);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    doc.descendants()
        .filter(|n| n.tag_name().name() == "legendEntry")
        .filter_map(|n| Some(n.first_element_child()?.attribute("val")?.to_owned()))
        .collect()
}

/// The first chart of a workbook, with these numbers left out of its legend.
fn without_names(session: &EditSession, hidden: &[u32], lines: bool) -> (Vec<u8>, String) {
    let bytes = write_xlsx(session.workbook()).unwrap();
    let parts = unpack(&bytes);
    let mut names = parts.keys().filter(|n| n.starts_with("xl/charts/chart"));
    let path = names.next().unwrap().clone();
    let source = with_part(&bytes, &path, |mut xml| {
        let at = xml.find("<c:legendPos").unwrap();
        let end = at + xml[at..].find("/>").unwrap() + 2;
        let entry = |at: &u32| {
            format!(r#"<c:legendEntry><c:idx val="{at}"/><c:delete val="1"/></c:legendEntry>"#)
        };
        let entries: String = hidden.iter().map(entry).collect();
        xml.insert_str(end, &entries);
        if lines {
            let line = r#"<c:trendline><c:trendlineType val="linear"/></c:trendline><c:cat>"#;
            assert_eq!(xml.matches("<c:cat>").count(), 2);
            xml = xml.replace("<c:cat>", line);
        }
        xml
    });
    (source, path)
}

#[test]
fn names_of_trend_lines_in_the_legend_follow_their_series() {
    // Two series are 0 and 1, and their trend lines 2 and 3.
    let (source, path) = without_names(&goods(false), &[2, 3], true);
    let added = C::AddSeries {
        name: "Again".into(),
        values: "B2:B4".into(),
    };
    let range = |cells: &str| C::Range {
        cells: cells.into(),
        in_rows: false,
    };
    let changes: [(ChartChange, &[&str]); 6] = [
        (added, &["3", "4"]),
        (C::SwapSeries(0), &["3", "2"]),
        (C::RemoveSeries(0), &["1"]),
        (C::RemoveSeries(1), &["1"]),
        (range("A1:B4"), &["1"]),
        (C::Title(None), &["2", "3"]),
    ];
    for (what, expected) in changes {
        let mut session = open(&source);
        change(&mut session, &what).unwrap();
        assert_eq!(entries(&session, &path), expected, "{what:?}");
    }
}

#[test]
fn names_of_slices_in_the_legend_stay_when_the_series_change() {
    let mut pie = goods(false);
    change(&mut pie, &C::Kind(ChartKind::Pie)).unwrap();
    let (source, path) = without_names(&pie, &[1], false);
    let mut session = open(&source);
    let range = C::Range {
        cells: "A1:B4".into(),
        in_rows: false,
    };
    change(&mut session, &range).unwrap();
    assert_eq!(entries(&session, &path), ["1"]);
}

#[test]
fn bars_that_become_columns_keep_all_their_settings() {
    const OWN: &str = r#"<invertIfNegative val="0"/><dPt><idx val="1"/><invertIfNegative val="0"/><spPr><a:solidFill xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:srgbClr val="C98B4B"/></a:solidFill></spPr></dPt>"#;
    let source = with(CHART, |xml| {
        xml.replace(r#"<barDir val="col"/>"#, r#"<barDir val="bar"/>"#)
            .replace("<cat>", &format!("{OWN}<cat>"))
            .replace(r#"<gapWidth val="150"/>"#, r#"<gapWidth val="40"/>"#)
    });
    let mut session = open(&source);
    change(&mut session, &C::Kind(ChartKind::Column)).unwrap();
    let (_, parts) = saved(&session);
    let xml = text(&parts, CHART);
    for kept in [OWN, r#"<gapWidth val="40"/>"#] {
        assert!(xml.contains(kept), "{kept}: {xml}");
    }
    assert!(xml.contains(r#"val="col""#) && !xml.contains(r#"<barDir val="bar"/>"#));
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let side = |axis: &str| {
        let axis = doc.descendants().find(|n| n.tag_name().name() == axis);
        let mut children = axis.unwrap().children();
        let side = children.find(|n| n.tag_name().name() == "axPos").unwrap();
        side.attribute("val").unwrap().to_owned()
    };
    assert_eq!((side("catAx"), side("valAx")), ("b".into(), "l".into()));
}

#[test]
fn series_in_rows_follow_the_columns() {
    let mut session = goods(false);
    let turned = C::Range {
        cells: "A1:C4".into(),
        in_rows: true,
    };
    change(&mut session, &turned).unwrap();
    session.insert_cols(0, 2, 1).unwrap();
    let chart = info(&session);
    assert_eq!(chart.series[0].values, "B2:D2");
    assert_eq!(chart.categories, "B1:D1");
    session.set_cell_input(0, 1, 2, "12").unwrap();
    let (mut again, _) = saved(&session);
    let shown = |session: &EditSession| {
        let sheet = &session.workbook().sheets[0];
        let chart = sheet.charts[0].resolved(session.workbook(), sheet);
        chart.series[0].cached_values.clone()
    };
    assert_eq!(shown(&again), [10., 12., 15.]);
    again.delete_cols(0, 1, 1).unwrap();
    assert_eq!(info(&again).series[0].values, "B2:C2");
    assert_eq!(shown(&again), [12., 15.]);
    saved(&again);
}

#[test]
fn preview_matches_commit_and_leaves_the_source_and_history_untouched() {
    use jadawel_core::layout::ChartPreview;
    for rtl in [false, true] {
        let mut session = open(&write_xlsx(goods(rtl).workbook()).unwrap());
        let initial = info(&session);
        let invalid = C::Range {
            cells: "A1:A4".into(),
            in_rows: false,
        };
        assert!(session.preview_chart(0, 0, &invalid).is_err());
        assert!(!session.can_undo());
        assert_eq!(info(&session), initial);
        for edit in [
            C::Range {
                cells: "A1:B4".into(),
                in_rows: false,
            },
            C::Kind(ChartKind::Line),
            C::Title(Some("المبيعات & sales".into())),
            C::Legend(LegendPlace::Left),
            C::AxisTitle(true, Some("Total".into())),
            C::Scale {
                min: Some(0.),
                max: Some(50.),
                step: Some(10.),
            },
            C::Grid(false),
            C::Format(Some("[$-2000401]#,##0".into())),
            C::Labels(true),
            C::Color(0, Color::rgb(20, 90, 150)),
        ] {
            let before = info(&session);
            let ChartPreview::Content(0, draft, colors) =
                session.preview_chart(0, 0, &edit).unwrap()
            else {
                panic!("missing chart draft")
            };
            assert_eq!(info(&session), before);
            change(&mut session, &edit).unwrap();
            let sheet = &session.workbook().sheets[0];
            assert_eq!(*draft, sheet.charts[0]);
            let after = info(&session);
            if let C::Color(0, expected) = edit {
                assert_eq!(colors.first(), Some(&Some(expected)));
                assert_eq!(after.series[0].color, expected);
            }
            if before != after {
                assert!(session.undo());
                assert_eq!(info(&session), before);
                assert!(session.redo());
                assert_eq!(info(&session), after);
            }
        }
        saved(&session);
    }
}

#[test]
fn spelling_in_chart_and_cell_is_one_ordinary_edit() {
    use jadawel_core::edit::TextPlace;
    let mut session = open(ONE);
    change(&mut session, &ChartChange::Title(Some("recieve".into()))).unwrap();
    change(
        &mut session,
        &ChartChange::AxisTitle(true, Some("recieve".into())),
    )
    .unwrap();
    session.set_cell_input(0, 10, 0, "recieve").unwrap();
    session.set_cell_input(0, 11, 0, "=\"recieve\"").unwrap();
    let edits: std::collections::BTreeMap<_, _> = session
        .spelling_text(0)
        .into_iter()
        .filter(|(_, t)| t == "recieve")
        .map(|(p, t)| (p, std::iter::once(0..t.len()).collect()))
        .collect();
    assert_eq!(edits.len(), 3);
    assert!(edits.contains_key(&TextPlace::Cell(10, 0)));
    session.correct_spelling(0, edits, "receive").unwrap();
    assert!(session.undo());
    assert_eq!(info(&session).title.as_deref(), Some("recieve"));
    assert!(session.redo());
    let (again, _) = saved(&session);
    assert_eq!(info(&again).title.as_deref(), Some("receive"));
    assert_eq!(
        again
            .spelling_text(0)
            .iter()
            .filter(|(_, t)| t == "receive")
            .count(),
        3
    );
}

#[test]
fn checker_writes_chart_alt_text_on_the_drawing_frame() {
    use jadawel_core::chart_edit::accessibility::Problem;
    let mut session = open(ONE);
    let finding = session
        .workbook()
        .accessibility_findings()
        .into_iter()
        .find(|f| f.problem == Problem::Chart(0))
        .unwrap();
    let description = "المبيعات < ٢٠٠ & growing";
    session.fix_accessibility(finding, description).unwrap();
    assert!(session.undo());
    assert!(session
        .workbook()
        .accessibility_findings()
        .contains(&finding));
    assert!(session.redo());
    let (again, parts) = saved(&session);
    let xml = text(&parts, DRAWING);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    assert!(doc
        .descendants()
        .any(|n| n.has_tag_name("cNvPr") && n.attribute("descr") == Some(description)));
    assert!(!again.workbook().accessibility_findings().contains(&finding));
}

#[test]
fn more_charts_round_trip_through_excel_parts() {
    use jadawel_core::model::{Errors, Trend};
    use ChartKind::*;
    let kinds = [
        Bar,
        BarStacked,
        BarPercent,
        ColumnStacked,
        ColumnPercent,
        LineStacked,
        LinePercent,
        AreaStacked,
        AreaPercent,
        Scatter,
        ScatterStraight,
        ScatterSmooth,
        Doughnut,
        Radar,
        Bubble,
        StockHlc,
        StockOhlc,
        StockVolumeHlc,
        StockVolumeOhlc,
        Combo,
    ];
    let mut session = EditSession::new_blank(true);
    for col in 0..=5 {
        session
            .set_cell_input(0, 0, col, &format!("Series {col}"))
            .unwrap();
        for row in 1..=4 {
            session
                .set_cell_input(0, row, col, &(row * row + col).to_string())
                .unwrap();
        }
    }
    for (i, kind) in kinds.into_iter().enumerate() {
        let end = match kind {
            StockHlc => 3,
            StockOhlc | StockVolumeHlc => 4,
            StockVolumeOhlc => 5,
            _ => 2,
        };
        session
            .insert_chart(0, MergedRange::clamped(0, 0, 4, end), kind)
            .unwrap();
        assert_eq!(session.chart_info(0, i).unwrap().kind, kind);
    }
    let trends = [
        Trend::Linear,
        Trend::Exponential,
        Trend::Logarithmic,
        Trend::Polynomial(2),
        Trend::Power,
        Trend::MovingAverage(2),
    ];
    let bars = [
        Errors::Fixed(1.),
        Errors::Percentage(5.),
        Errors::Deviation(1.),
        Errors::Standard,
        Errors::Custom {
            plus: vec![2.; 4],
            minus: vec![1.; 4],
        },
        Errors::Fixed(2.),
    ];
    for (i, t) in trends.into_iter().enumerate() {
        session
            .change_chart(0, i, &C::Trendline(0, Some(t), i != 5, i != 5))
            .unwrap();
        session
            .change_chart(0, i, &C::ErrorBars(0, Some(bars[i].clone())))
            .unwrap();
        session.change_chart(0, i, &C::DataTable(true)).unwrap();
    }
    let bytes = write_xlsx(session.workbook()).unwrap();
    if let Some(dir) = std::env::var_os("JADAWEL_XLSX_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("more-charts.xlsx"), &bytes).unwrap();
    }
    let mut again = open(&bytes);
    for (i, kind) in kinds.into_iter().enumerate() {
        let chart = &again.workbook().sheets[0].charts[i];
        assert_eq!(chart.kind, kind);
        if i < trends.len() {
            assert_eq!(chart.series[0].trend, Some(trends[i]));
            assert_eq!(chart.series[0].errors.as_ref(), Some(&bars[i]));
            assert!(chart.look.data_table);
        }
        if kind == Bubble {
            assert_eq!(chart.series[0].sizes, [3., 6., 11., 18.]);
        }
        if kind == Combo {
            assert!(chart.series[1].secondary);
        }
        if kind.base() == Bar {
            assert_eq!(chart.look.from_right, Some(true));
        }
    }
    for edit in [
        C::Trendline(0, None, false, false),
        C::ErrorBars(0, None),
        C::DataTable(false),
        C::Kind(Combo),
        C::Kind(Radar),
        C::Kind(ScatterSmooth),
    ] {
        again.change_chart(0, 0, &edit).unwrap();
    }
    assert_eq!(info(&again).kind, ScatterSmooth);
}

#[test]
fn an_unrecognized_group_keeps_its_xml_and_follows_its_source() {
    let bytes = with(CHART, |xml| xml.replace("barChart", "futureChart"));
    let mut session = open(&bytes);
    assert_eq!(info(&session).kind, ChartKind::Unknown);
    let saved = write_xlsx(session.workbook()).unwrap();
    assert_eq!(unpack(&bytes)[CHART], unpack(&saved)[CHART]);

    session.rename_sheet(0, "New sales").unwrap();
    session.insert_cols(0, 0, 1).unwrap();
    let saved = write_xlsx(session.workbook()).unwrap();
    let xml = text(&unpack(&saved), CHART);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let group = doc
        .descendants()
        .find(|n| n.has_tag_name("futureChart"))
        .unwrap();
    assert!(group
        .descendants()
        .any(|n| n.has_tag_name("f") && n.text() == Some("'New sales'!$C$2:$C$4")));
    assert_eq!(info(&open(&saved)).kind, ChartKind::Unknown);
}

#[test]
fn imported_depth_is_explicit_and_the_original_part_survives() {
    let bytes = with(CHART, |xml| xml.replace("barChart", "bar3DChart"));
    let book = open(&bytes);
    assert!(info(&book).look.flat);
    let output = write_xlsx(book.workbook()).unwrap();
    assert_eq!(unpack(&bytes)[CHART], unpack(&output)[CHART]);
}
