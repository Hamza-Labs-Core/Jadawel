// SPDX-License-Identifier: MPL-2.0
//! Charts that become one of the other kind of file and go back, and maps with colors.
mod package;

use jadawel_core::chart_edit::{ChartChange, ChartInfo};
use jadawel_core::chart_look::LegendPlace;
use jadawel_core::model::{ChartKind, Color, MergedRange};
use jadawel_core::modern_chart::{map_color, MAP_COLORS};
use jadawel_core::{write_xlsx, EditSession, SecurityLimits};
use package::Package;
use ChartKind::*;

const OLDER: [ChartKind; 9] = [
    Column,
    Bar,
    Line,
    Area,
    Pie,
    Doughnut,
    Radar,
    ColumnStacked,
    ScatterSmooth,
];
const NEWER: [ChartKind; 8] = [
    Waterfall, Histogram, Pareto, BoxWhisker, Treemap, Sunburst, Funnel, RegionMap,
];
const DRAWING: &str = "xl/drawings/drawing1.xml";
const BLUE: Color = Color::rgb(0x12, 0x34, 0xAB);

/// Countries with their sales, and what they cost.
fn book(kind: ChartKind, columns: u32) -> EditSession {
    let mut e = EditSession::new_blank(false);
    let rows = [
        ["Country", "Sales", "Cost"],
        ["Egypt", "80", "8"],
        ["Jordan", "40", "7"],
        ["مصر & Co", "16", "3"],
        ["Tunis", "10", "2"],
    ];
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            e.set_cell_input(0, r as u32, c as u32, text).unwrap();
        }
    }
    e.insert_chart(0, MergedRange::clamped(0, 0, 4, columns), kind)
        .unwrap();
    e
}

fn open(bytes: &[u8]) -> EditSession {
    EditSession::open(bytes, Some("charts.xlsx"), &SecurityLimits::default()).unwrap()
}

fn info(e: &EditSession) -> ChartInfo {
    e.chart_info(0, 0).unwrap()
}

fn change(e: &mut EditSession, what: ChartChange) {
    let done = e.change_chart(0, 0, &what);
    done.unwrap_or_else(|error| panic!("{what:?}: {error}"));
}

/// The file, after a look at whether it has the parts of this kind and no others.
fn saved(e: &EditSession, kind: ChartKind) -> Package {
    let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
    let count = |start: &str| {
        let parts = file.parts.keys();
        parts.filter(|path| path.starts_with(start)).count()
    };
    let extended = count("xl/charts/chartEx");
    let all = file.parts.keys().filter(|path| {
        path.strip_prefix("xl/charts/")
            .is_some_and(|name| name.starts_with("chart") && !name.contains('/'))
    });
    assert_eq!(all.count(), 1, "{kind:?}: {:?}", file.parts.keys());
    assert_eq!(extended, usize::from(kind.modern()), "{kind:?}");
    // Older programs get a picture of what they do not know.
    assert_eq!(count("xl/media/"), usize::from(kind.modern()), "{kind:?}");
    let drawing = file.text(DRAWING);
    for tag in ["<mc:Choice", "<mc:Fallback"] {
        let found = drawing.matches(tag).count();
        assert_eq!(found, usize::from(kind.modern()), "{kind:?}: {drawing}");
    }
    let types = file.text("[Content_Types].xml");
    for path in file.parts.keys().filter(|p| p.starts_with("xl/charts/")) {
        assert!(path.contains("_rels") || types.contains(&format!("/{path}")));
    }
    for (path, data) in &file.parts {
        if path.ends_with(".xml") || path.ends_with(".rels") {
            let text = std::str::from_utf8(data).unwrap();
            roxmltree::Document::parse(text).unwrap_or_else(|why| panic!("{path}: {why}"));
        }
    }
    file
}

/// What stays the same whatever the chart becomes.
fn same(info: &ChartInfo, kind: ChartKind) {
    assert_eq!(info.kind, kind);
    assert_eq!(info.title.as_deref(), Some("Sales & more"), "{kind:?}");
    assert_eq!(info.categories, "A2:A5", "{kind:?}");
    assert_eq!(info.series.len(), 1, "{kind:?}");
    assert_eq!(info.series[0].values, "B2:B5", "{kind:?}");
    assert_eq!(info.series[0].name, "Sales", "{kind:?}");
}

/// Both ways between two kinds: in the app, after undo and in saved files.
fn convert(from: ChartKind, to: ChartKind) {
    let mut e = book(from, 1);
    let title = Some("Sales & more".to_owned());
    change(&mut e, ChartChange::Title(title));
    let place = e.workbook().sheets[0].charts[0].anchor.clone();
    let before = info(&e);
    same(&before, from);
    for keep_open in [true, false] {
        change(&mut e, ChartChange::Kind(to));
        same(&info(&e), to);
        assert!(e.undo());
        assert_eq!(info(&e), before, "{from:?} to {to:?}");
        assert!(e.redo());
        same(&info(&e), to);
        let file = saved(&e, to);
        let mut again = open(&file.bytes());
        same(&info(&again), to);
        let anchor = &again.workbook().sheets[0].charts[0].anchor;
        assert_eq!(
            (anchor.from_row, anchor.from_col, anchor.to_row),
            (place.from_row, place.from_col, place.to_row)
        );
        change(&mut again, ChartChange::Kind(from));
        same(&info(&again), from);
        let back = saved(&again, from);
        same(&info(&open(&back.bytes())), from);
        if keep_open {
            // The next round starts with a chart of a file.
            assert!(e.undo());
            e = open(&saved(&e, from).bytes());
            assert_eq!(info(&e).title, before.title);
            if info(&e) != before {
                return convert_opened(e, from, to);
            }
        }
    }
}

fn convert_opened(mut e: EditSession, from: ChartKind, to: ChartKind) {
    let before = info(&e);
    change(&mut e, ChartChange::Kind(to));
    same(&info(&e), to);
    let file = saved(&e, to);
    same(&info(&open(&file.bytes())), to);
    assert!(e.undo());
    assert_eq!(info(&e), before);
    saved(&e, from);
}

#[test]
fn every_newer_kind_becomes_a_column_chart_and_goes_back() {
    for kind in NEWER {
        convert(kind, Column);
    }
}

#[test]
fn every_older_kind_becomes_a_newer_one_and_goes_back() {
    for (at, kind) in OLDER.into_iter().enumerate() {
        convert(kind, NEWER[at % NEWER.len()]);
        convert(kind, Treemap);
    }
}

#[test]
fn the_color_the_legend_and_other_charts_stay() {
    let mut e = book(Column, 1);
    e.insert_chart(0, MergedRange::clamped(0, 0, 4, 2), Line)
        .unwrap();
    change(&mut e, ChartChange::Color(0, BLUE));
    change(&mut e, ChartChange::Legend(LegendPlace::Bottom));
    let other = e.chart_info(0, 1).unwrap();
    for kind in [Funnel, Bar, Waterfall, Line] {
        change(&mut e, ChartChange::Kind(kind));
        let own = info(&e);
        assert_eq!(own.series[0].color, BLUE, "{kind:?}");
        assert_eq!(own.look.legend, LegendPlace::Bottom, "{kind:?}");
        assert_eq!(e.chart_info(0, 1).unwrap(), other);
        let file = Package::read_all(&write_xlsx(e.workbook()).unwrap());
        let again = open(&file.bytes());
        assert_eq!(info(&again).series[0].color, BLUE, "{kind:?}");
        assert_eq!(again.chart_info(0, 1).unwrap().kind, Line);
    }
}

#[test]
fn a_kind_for_one_series_takes_the_first_and_undo_has_the_others() {
    let mut e = book(Column, 2);
    let before = info(&e);
    assert_eq!(before.series.len(), 2);
    change(&mut e, ChartChange::Kind(Pareto));
    let own = info(&e);
    assert_eq!(own.series.len(), 1);
    assert_eq!(own.series[0].values, "B2:B5");
    assert!(e.undo());
    assert_eq!(info(&e), before);
    change(&mut e, ChartChange::Kind(BoxWhisker));
    assert_eq!(info(&e).series.len(), 2);
}

#[test]
fn a_chart_that_cannot_become_another_kind_stays() {
    let mut e = book(Treemap, 1);
    let (before, revision) = (info(&e), e.revision());
    // It needs three series.
    let error = e.change_chart(0, 0, &ChartChange::Kind(StockHlc));
    assert!(error.is_err());
    assert_eq!((info(&e), e.revision()), (before, revision));
    let mut e = book(Column, 1);
    e.set_cell_input(0, 1, 1, "-5").unwrap();
    let revision = e.revision();
    for kind in [Funnel, Treemap, Sunburst] {
        assert!(e.change_chart(0, 0, &ChartChange::Kind(kind)).is_err());
    }
    assert_eq!((info(&e).kind, e.revision()), (Column, revision));
    // A waterfall can go down.
    change(&mut e, ChartChange::Kind(Waterfall));
}

#[test]
fn a_map_can_be_made_and_changed() {
    let mut e = book(RegionMap, 1);
    assert_eq!(info(&e).map_colors, Some(MAP_COLORS));
    let colors = [BLUE, Color::rgb(0xFF, 0xFF, 0xFF), Color::rgb(0xAA, 0, 0)];
    change(&mut e, ChartChange::MapColors(colors));
    change(&mut e, ChartChange::Title(Some("خريطة".into())));
    change(&mut e, ChartChange::Legend(LegendPlace::Bottom));
    change(&mut e, ChartChange::Labels(true));
    change(
        &mut e,
        ChartChange::Range {
            cells: "A1:B4".into(),
            in_rows: false,
        },
    );
    for round in 0..2 {
        let own = info(&e);
        assert_eq!(own.kind, RegionMap, "{round}");
        assert_eq!(own.map_colors, Some(colors), "{round}");
        assert_eq!(own.title.as_deref(), Some("خريطة"), "{round}");
        assert_eq!(own.look.legend, LegendPlace::Bottom, "{round}");
        assert_eq!(own.look.labels, Some(true), "{round}");
        assert_eq!(own.categories, "A2:A4", "{round}");
        assert_eq!(own.series[0].values, "B2:B4", "{round}");
        let file = saved(&e, RegionMap);
        let xml = file.text("xl/charts/chartEx1.xml");
        let places: Vec<_> = ["minColor", "midColor", "maxColor", "valueColorPositions"]
            .iter()
            .map(|name| xml.find(&format!("<cx:{name}")).unwrap())
            .collect();
        assert!(places.is_sorted(), "{xml}");
        assert!(xml.contains(r#"layoutId="regionMap""#), "{xml}");
        assert!(xml.contains(r#"<cx:numDim type="colorVal">"#), "{xml}");
        e = open(&file.bytes());
    }
    change(&mut e, ChartChange::MapColors(MAP_COLORS));
    assert_eq!(info(&e).map_colors, Some(MAP_COLORS));
    assert!(e.undo());
    assert_eq!(info(&e).map_colors, Some(colors));
    // Only a map has them.
    change(&mut e, ChartChange::Kind(Column));
    assert_eq!(info(&e).map_colors, None);
    let error = e.change_chart(0, 0, &ChartChange::MapColors(colors));
    assert!(error.is_err());
}

#[test]
fn the_color_of_a_region_is_between_those_of_the_map() {
    let grey = |own: u8| Color::rgb(own, own, own);
    let colors = [grey(0), grey(100), grey(200)];
    for (part, own) in [(0., 0), (0.25, 50), (0.5, 100), (0.75, 150), (1., 200)] {
        assert_eq!(map_color(colors, part), grey(own), "{part}");
    }
}

/// People are asked before a chart loses series that no file brings back.
#[test]
fn a_chart_says_how_many_series_another_kind_drops() {
    let e = book(Column, 2);
    for kind in NEWER {
        // Boxes stand beside each other, one for each series.
        let expected = usize::from(kind != BoxWhisker);
        assert_eq!(e.series_lost(0, 0, kind), expected, "{kind:?}");
        assert_eq!(book(Column, 1).series_lost(0, 0, kind), 0, "{kind:?}");
    }
    for kind in [Bar, Line, Area, ColumnStacked] {
        assert_eq!(e.series_lost(0, 0, kind), 0, "{kind:?}");
    }
    // What is said is what happens.
    let mut again = open(&saved(&e, Column).bytes());
    change(&mut again, ChartChange::Kind(Funnel));
    let mut again = open(&saved(&again, Funnel).bytes());
    change(&mut again, ChartChange::Kind(Column));
    assert_eq!(info(&again).series.len(), info(&e).series.len() - 1);
    assert_eq!(again.series_lost(0, 0, Treemap), 0);
    assert_eq!(
        (e.series_lost(0, 9, Funnel), e.series_lost(9, 0, Funnel)),
        (0, 0)
    );
}
