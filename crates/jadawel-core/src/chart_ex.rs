// SPDX-License-Identifier: MPL-2.0
//! Office chart extensions (MS-ODRAWXML 2.24). Data IDs associate layouts
//! with their dimensions independently of plot order.
use crate::{
    chart_look::{child, title_text, LegendPlace},
    chart_parts::escape,
    model::{ChartKind, ChartModel, ChartSeries, Color, DrawingAnchor},
    modern_chart::{between, Bins, MAP_COLORS},
};
use roxmltree::{Document, Node};
use std::{collections::HashMap, fmt::Write};

pub(crate) const CX: &str = "http://schemas.microsoft.com/office/drawing/2014/chartex";
pub(crate) const REL: &str = "http://schemas.microsoft.com/office/2014/relationships/chartEx";
pub(crate) const MIME: &str = "application/vnd.ms-office.chartex+xml";

pub(crate) fn is_extended(raw: &str) -> bool {
    Document::parse(raw).is_ok_and(|d| d.root_element().has_tag_name((CX, "chartSpace")))
}

pub(crate) fn frame<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    if node.has_tag_name("graphicFrame") {
        return Some(node);
    }
    if !node.has_tag_name("AlternateContent") {
        return None;
    }
    node.children()
        .filter(|n| n.has_tag_name("Choice"))
        .filter_map(|n| child(n, "graphicFrame"))
        .find(|n| n.descendants().any(|c| c.has_tag_name((CX, "chart"))))
}

fn layout(id: &str) -> ChartKind {
    use ChartKind::*;
    match id {
        "waterfall" => Waterfall,
        // Excel uses clusteredColumn + layoutPr/binning for histograms.
        "histogram" | "clusteredColumn" => Histogram,
        "paretoLine" => Pareto,
        "boxWhisker" => BoxWhisker,
        "treemap" => Treemap,
        "sunburst" => Sunburst,
        "funnel" => Funnel,
        "regionMap" => RegionMap,
        _ => Unknown,
    }
}

fn text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    child(node, tag)?.text().map(str::to_owned)
}

fn title(node: Node<'_, '_>) -> Option<String> {
    title_text(node).or_else(|| text(child(child(node, "tx")?, "txData")?, "v"))
}

fn data<'a, 'i>(root: Node<'a, 'i>) -> HashMap<&'a str, Node<'a, 'i>> {
    child(root, "chartData")
        .into_iter()
        .flat_map(|d| d.children())
        .filter(|n| n.has_tag_name("data"))
        .filter_map(|n| Some((n.attribute("id")?, n)))
        .collect()
}

fn series<'a, 'i>(root: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    child(root, "chart")
        .and_then(|n| child(n, "plotArea"))
        .and_then(|n| child(n, "plotAreaRegion"))
        .into_iter()
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name("series"))
}

fn id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    child(node, "dataId")?.attribute("val")
}

// Don't allocate according to an unchecked ptCount or a sparse index from a file.
fn read_level(node: Node<'_, '_>, left: &mut usize) -> Option<Vec<String>> {
    let mut count = node
        .attribute("ptCount")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0usize);
    let mut points = Vec::new();
    for pt in node.children().filter(|n| n.has_tag_name("pt")) {
        let index = pt.attribute("idx")?.parse::<usize>().ok()?;
        count = count.max(index.checked_add(1)?);
        points.push((index, pt.text().unwrap_or_default()));
    }
    *left = left.checked_sub(count)?;
    let mut values = vec![String::new(); count];
    for (at, v) in points {
        values[at] = v.to_string();
    }
    Some(values)
}

fn dimensions(node: Node<'_, '_>, s: &mut ChartSeries, left: &mut usize) -> Option<()> {
    for dim in node.children().filter(Node::is_element) {
        let formula = child(dim, "f");
        if let Some(f) = formula {
            s.modern.in_rows = f.attribute("dir") == Some("row");
        }
        let mut levels = dim.children().filter(|n| n.has_tag_name("lvl"));
        if dim.has_tag_name("strDim") && dim.attribute("type") == Some("cat") {
            s.categories_formula = text(dim, "f");
            for (i, lvl) in levels.enumerate() {
                if i >= 64 {
                    return None;
                }
                let values = read_level(lvl, left)?;
                // As in multiLvlStrCache the innermost category is first.
                if i == 0 {
                    s.cached_categories = values;
                } else {
                    s.modern.parents.push(values);
                }
            }
            s.modern.parents.reverse();
        } else if dim.has_tag_name("strDim")
            && dim.attribute("type") == Some("colorStr")
            && s.group == ChartKind::RegionMap
        {
            s.values_formula = text(dim, "f");
            s.modern.map_classes = Some(match levels.next() {
                Some(lvl) => read_level(lvl, left)?,
                None => Vec::new(),
            });
        } else if dim.has_tag_name("numDim")
            && matches!(
                dim.attribute("type"),
                Some("val" | "colorVal" | "size") | None
            )
        {
            s.values_formula = text(dim, "f");
            if let Some(lvl) = levels.next() {
                let values = read_level(lvl, left)?;
                for (at, v) in values.into_iter().enumerate() {
                    let value = v.trim().parse::<f64>().ok().filter(|v| v.is_finite());
                    if value.is_none() {
                        s.missing.insert(at);
                    }
                    s.cached_values.push(value.unwrap_or_default());
                }
            }
        }
    }
    Some(())
}

pub(crate) fn read(doc: &Document<'_>, anchor: DrawingAnchor) -> ChartModel {
    use ChartKind::*;
    let root = doc.root_element();
    let mut chart = ChartModel {
        anchor: anchor.clamped(),
        ..Default::default()
    };
    let Some(plot) = child(root, "chart") else {
        return chart;
    };
    chart.title = child(plot, "title").and_then(title);
    chart.look.has_no_title = chart.title.is_none();
    let legend = child(plot, "legend");
    chart.show_legend = legend.is_some();
    chart.look.legend = match legend.map(|n| n.attribute("pos")) {
        None => LegendPlace::Hidden,
        Some(Some("t")) => LegendPlace::Top,
        Some(Some("b")) => LegendPlace::Bottom,
        Some(Some("l")) => LegendPlace::Left,
        _ => LegendPlace::Right,
    };
    let mut data = data(root);
    let mut left = 262_144;
    for n in series(root) {
        let kind = layout(n.attribute("layoutId").unwrap_or_default());
        if kind == Pareto && chart.kind == Histogram {
            chart.kind = Pareto;
            continue;
        }
        if chart.kind == Unknown {
            chart.kind = kind;
        }
        if chart.series.len() >= 64 {
            chart.series[0].too_large = true;
            break;
        }
        let mut s = ChartSeries {
            group: kind,
            name: title(n),
            ..Default::default()
        };
        s.name_formula = child(n, "tx")
            .and_then(|n| child(n, "txData"))
            .and_then(|t| text(t, "f"));
        // A Pareto line shares its owner's data. Don't expand repeated references.
        let Some(d) = id(n).and_then(|id| data.remove(id)) else {
            continue;
        };
        if dimensions(d, &mut s, &mut left).is_none() {
            s.too_large = true;
        }
        chart.look.labels = Some(child(n, "dataLabels").is_some());
        s.modern.color = child(n, "spPr")
            .and_then(|p| p.descendants().find(|c| c.has_tag_name("srgbClr")))
            .and_then(|c| crate::model::Color::from_hex(c.attribute("val")?));
        if kind == RegionMap {
            s.modern.map_colors = child(n, "valueColors").map(map_colors);
        }
        if let Some(pr) = child(n, "layoutPr") {
            let opt = &mut s.modern;
            if let Some(vis) = child(pr, "visibility") {
                let off = |k: &str| matches!(vis.attribute(k), Some("0" | "false"));
                opt.hide_connectors = off("connectorLines");
                opt.hide_mean = off("meanMarker");
                opt.hide_outliers = off("outliers");
            }
            if let Some(st) = child(pr, "subtotals") {
                opt.subtotals = st
                    .children()
                    .filter(|n| n.has_tag_name("idx"))
                    .filter_map(|n| n.attribute("val")?.parse().ok())
                    .collect();
            }
            opt.exclusive = child(pr, "statistics").and_then(|s| s.attribute("quartileMethod"))
                == Some("exclusive");
            if child(pr, "aggregation").is_some() {
                opt.bins = Bins::Category;
            }
            if let Some(b) = child(pr, "binning") {
                if let Some(n) = text(b, "binCount").and_then(|s| s.parse().ok()) {
                    opt.bins = Bins::Count(n);
                }
                if let Some(w) = text(b, "binSize").and_then(|s| s.parse().ok()) {
                    opt.bins = Bins::Width(w);
                }
                opt.left_closed = b.attribute("intervalClosed") == Some("l");
                let bound = |name: &str| {
                    b.attribute(name)?
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                };
                opt.underflow = bound("underflow");
                opt.overflow = bound("overflow");
            }
        }
        chart.series.push(s);
    }
    chart
}

/// The colors of a map, from the smallest value to the largest one. What only the theme
/// knows is as in a map without colors of its own.
fn map_colors(node: Node<'_, '_>) -> [Color; 3] {
    let stop = |name: &str| {
        let found = child(node, name)?
            .descendants()
            .find(|n| n.has_tag_name("srgbClr"))?;
        Color::from_hex(found.attribute("val")?)
    };
    let low = stop("minColor").unwrap_or(MAP_COLORS[0]);
    let high = stop("maxColor").unwrap_or(MAP_COLORS[2]);
    // Two colors have nothing else than their mixture in the middle.
    let middle = stop("midColor").unwrap_or_else(|| match child(node, "midColor") {
        Some(_) => MAP_COLORS[1],
        None => between(low, high, 0.5),
    });
    [low, middle, high]
}

fn map_colors_xml(colors: [Color; 3]) -> String {
    let mut xml = String::from(
        r#"<cx:valueColors xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">"#,
    );
    for (name, color) in ["minColor", "midColor", "maxColor"].into_iter().zip(colors) {
        write!(
            xml,
            r#"<cx:{name}><a:srgbClr val="{}"/></cx:{name}>"#,
            crate::chart_parts::rgb(color)
        )
        .unwrap();
    }
    xml.push_str(r#"</cx:valueColors><cx:valueColorPositions count="3"><cx:min><cx:extremeValue/></cx:min><cx:mid><cx:percent val="50"/></cx:mid><cx:max><cx:extremeValue/></cx:max></cx:valueColorPositions>"#);
    xml
}

/// The cells with the names and the values of a series, and what they had.
fn data_xml(kind: ChartKind, s: &ChartSeries) -> String {
    let mut xml = String::new();
    if s.categories_formula.is_some() || !s.cached_categories.is_empty() {
        write!(
            xml,
            r#"<cx:strDim type="cat">{}{}</cx:strDim>"#,
            formula(&s.categories_formula, s.modern.in_rows),
            levels(s, false)
        )
        .unwrap();
    }
    let values = formula(&s.values_formula, s.modern.in_rows);
    let is_map = kind == ChartKind::RegionMap;
    if let Some(classes) = s.modern.map_classes.as_ref().filter(|_| is_map) {
        write!(
            xml,
            r#"<cx:strDim type="colorStr">{values}<cx:lvl ptCount="{}">"#,
            classes.len()
        )
        .unwrap();
        for (i, class) in classes.iter().enumerate() {
            write!(xml, r#"<cx:pt idx="{i}">{}</cx:pt>"#, escape(class)).unwrap();
        }
        xml.push_str("</cx:lvl></cx:strDim>");
        return xml;
    }
    let dimension = if is_map { "colorVal" } else { "val" };
    write!(
        xml,
        r#"<cx:numDim type="{dimension}">{values}{}</cx:numDim>"#,
        levels(s, true)
    )
    .unwrap();
    xml
}

const LABELS: &str =
    r#"<cx:dataLabels><cx:visibility seriesName="0" categoryName="1" value="1"/></cx:dataLabels>"#;

fn formula(f: &Option<String>, rows: bool) -> String {
    let dir = if rows { "row" } else { "col" };
    f.as_ref().map_or_else(String::new, |f| {
        format!(r#"<cx:f dir="{dir}">{}</cx:f>"#, escape(f))
    })
}

fn levels(s: &ChartSeries, numeric: bool) -> String {
    let mut xml = String::new();
    if numeric {
        let count = s.cached_values.len();
        write!(xml, r#"<cx:lvl ptCount="{count}" formatCode="General">"#).unwrap();
        for (i, v) in s.cached_values.iter().enumerate() {
            if v.is_finite() && !s.missing.contains(&i) {
                write!(xml, r#"<cx:pt idx="{i}">{v}</cx:pt>"#).unwrap();
            }
        }
        xml.push_str("</cx:lvl>");
    } else {
        for level in std::iter::once(&s.cached_categories).chain(s.modern.parents.iter().rev()) {
            write!(xml, r#"<cx:lvl ptCount="{}">"#, level.len()).unwrap();
            for (i, v) in level.iter().enumerate() {
                write!(xml, r#"<cx:pt idx="{i}">{}</cx:pt>"#, escape(v)).unwrap();
            }
            xml.push_str("</cx:lvl>");
        }
    }
    xml
}

fn tx(value: &str, source: &Option<String>) -> String {
    format!(
        "<cx:tx><cx:txData>{}<cx:v>{}</cx:v></cx:txData></cx:tx>",
        formula(source, false),
        escape(value)
    )
}

fn properties(kind: ChartKind, s: &ChartSeries) -> String {
    use ChartKind::*;
    let opt = &s.modern;
    let mut p = String::new();
    match kind {
        Waterfall => {
            write!(
                p,
                r#"<cx:visibility connectorLines="{}"/>"#,
                u8::from(!opt.hide_connectors)
            )
            .unwrap();
            if !opt.subtotals.is_empty() {
                p.push_str("<cx:subtotals>");
                for i in &opt.subtotals {
                    write!(p, r#"<cx:idx val="{i}"/>"#).unwrap();
                }
                p.push_str("</cx:subtotals>");
            }
        }
        Histogram | Pareto => {
            if opt.bins == Bins::Category {
                return "<cx:aggregation/>".into();
            }
            let side = if opt.left_closed { "l" } else { "r" };
            write!(p, r#"<cx:binning intervalClosed="{side}""#).unwrap();
            for (key, value) in [("underflow", opt.underflow), ("overflow", opt.overflow)] {
                if let Some(v) = value {
                    write!(p, r#" {key}="{v}""#).unwrap();
                }
            }
            p.push('>');
            match opt.bins {
                Bins::Count(n) => write!(p, "<cx:binCount>{n}</cx:binCount>").unwrap(),
                Bins::Width(w) => write!(p, "<cx:binSize>{w}</cx:binSize>").unwrap(),
                _ => {}
            }
            p.push_str("</cx:binning>");
        }
        BoxWhisker => {
            let method = if opt.exclusive {
                "exclusive"
            } else {
                "inclusive"
            };
            write!(p,r#"<cx:visibility meanMarker="{}" outliers="{}"/><cx:statistics quartileMethod="{method}"/>"#,u8::from(!opt.hide_mean),u8::from(!opt.hide_outliers)).unwrap();
        }
        Treemap => p.push_str(r#"<cx:parentLabelLayout val="banner"/>"#),
        _ => {}
    }
    p
}

fn chart_title(chart: &ChartModel) -> String {
    chart
        .title
        .as_deref()
        .filter(|_| !chart.look.has_no_title)
        .map_or_else(String::new, |t| {
            format!("<cx:title>{}</cx:title>", tx(t, &None))
        })
}

fn legend(chart: &ChartModel) -> String {
    if !chart.show_legend {
        return String::new();
    }
    let pos = match chart.look.legend {
        LegendPlace::Top => "t",
        LegendPlace::Left => "l",
        LegendPlace::Right => "r",
        _ => "b",
    };
    format!(r#"<cx:legend pos="{pos}"/>"#)
}

pub(crate) fn generate(chart: &ChartModel) -> String {
    use ChartKind::*;
    let layout = match chart.kind {
        Waterfall => "waterfall",
        Histogram | Pareto => "clusteredColumn",
        BoxWhisker => "boxWhisker",
        Treemap => "treemap",
        Sunburst => "sunburst",
        Funnel => "funnel",
        RegionMap => "regionMap",
        _ => unreachable!(),
    };
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cx:chartSpace xmlns:cx="{CX}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><cx:chartData>"#
    );
    let mut plot = String::new();
    let axes = matches!(chart.kind, Waterfall | Histogram | Pareto | BoxWhisker);
    for (i, s) in chart.series.iter().enumerate() {
        let data = data_xml(chart.kind, s);
        write!(xml, r#"<cx:data id="{i}">{data}</cx:data>"#).unwrap();
        write!(plot, r#"<cx:series layoutId="{layout}" formatIdx="{i}">"#).unwrap();
        if let Some(name) = &s.name {
            plot.push_str(&tx(name, &s.name_formula));
        }
        if let Some(c) = s.modern.color {
            write!(
                plot,
                r#"<cx:spPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill></cx:spPr>"#,
                crate::chart_parts::rgb(c)
            )
            .unwrap();
        }
        if chart.kind == RegionMap {
            plot.push_str(&map_colors_xml(s.modern.map_colors.unwrap_or(MAP_COLORS)));
        }
        if chart
            .look
            .labels
            .unwrap_or(matches!(chart.kind, Treemap | Sunburst | Funnel))
        {
            plot.push_str(LABELS);
        }
        let pr = properties(chart.kind, s);
        write!(
            plot,
            r#"<cx:dataId val="{i}"/><cx:layoutPr>{pr}</cx:layoutPr>"#
        )
        .unwrap();
        if axes {
            plot.push_str("<cx:axisId>0</cx:axisId><cx:axisId>1</cx:axisId>");
        }
        plot.push_str("</cx:series>");
    }
    if chart.kind == Pareto {
        plot.push_str(r#"<cx:series layoutId="paretoLine" ownerIdx="0"><cx:axisId>0</cx:axisId><cx:axisId>2</cx:axisId></cx:series>"#);
    }
    write!(
        xml,
        "</cx:chartData><cx:chart>{}<cx:plotArea><cx:plotAreaRegion>{plot}</cx:plotAreaRegion>",
        chart_title(chart)
    )
    .unwrap();
    if axes {
        xml.push_str(r#"<cx:axis id="0"><cx:catScaling/><cx:tickLabels/></cx:axis><cx:axis id="1"><cx:valScaling/><cx:majorGridlines/><cx:tickLabels/></cx:axis>"#);
        if chart.kind == Pareto {
            xml.push_str(
                r#"<cx:axis id="2"><cx:valScaling min="0" max="1"/><cx:tickLabels/></cx:axis>"#,
            );
        }
    }
    write!(
        xml,
        "</cx:plotArea>{}</cx:chart></cx:chartSpace>",
        legend(chart)
    )
    .unwrap();
    xml
}

// Patch only caches whose local sources changed. In particular never rebuild
// geography, external data, vendor extensions or map caches on ordinary save.
pub(crate) fn refresh(raw: &str, chart: &ChartModel, old: &ChartModel) -> String {
    if chart.series == old.series {
        return raw.to_owned();
    }
    let Ok(doc) = Document::parse(raw) else {
        return raw.to_owned();
    };
    let root = doc.root_element();
    // The places that a map found belong to the names it had then.
    if series(root).any(|n| n.descendants().any(|n| n.has_tag_name("geography"))) {
        return raw.to_owned();
    }
    let mut data = data(root);
    let mut edits = Vec::new();
    for ((node, s), before) in series(root)
        .filter(|n| id(*n).is_some())
        .zip(&chart.series)
        .zip(&old.series)
    {
        let Some(d) = id(node).and_then(|i| data.remove(i)) else {
            continue;
        };
        if s.name != before.name {
            if let Some(value) = child(node, "tx")
                .and_then(|n| child(n, "txData"))
                .and_then(|n| child(n, "v"))
            {
                if let Some(t) = value.first_child() {
                    edits.push((t.range(), escape(s.name.as_deref().unwrap_or_default())));
                }
            }
        }
        for dim in d.children().filter(Node::is_element) {
            let numeric = dim.has_tag_name("numDim");
            let changed = if numeric {
                s.cached_values != before.cached_values || s.missing != before.missing
            } else {
                dim.has_tag_name("strDim")
                    && dim.attribute("type") != Some("colorStr")
                    && (s.cached_categories != before.cached_categories
                        || s.modern.parents != before.modern.parents)
            };
            if !changed || child(dim, "f").is_none() {
                continue;
            }
            let mut lvls = dim.children().filter(|n| n.has_tag_name("lvl"));
            let new = with_prefix(dim, &levels(s, numeric));
            if let Some(first) = lvls.next() {
                edits.push((first.range(), new));
                edits.extend(lvls.map(|n| (n.range(), String::new())));
            } else if let Some(last) = dim.children().rfind(Node::is_element) {
                let at = last.range().end;
                edits.push((at..at, new));
            }
        }
    }
    crate::drawing_shift::apply_edits(raw, edits)
}

/// A caption or legend edit leaves imported layout settings, linked data,
/// cached formatting and extensions in place, including on charts without data.
pub(crate) fn set_caption(raw: &str, chart: &ChartModel, is_title: bool) -> Option<String> {
    let doc = Document::parse(raw).ok()?;
    let container = child(doc.root_element(), "chart")?;
    let plot = child(container, "plotArea")?;
    let (tag, at, new) = if is_title {
        ("title", plot.range().start, chart_title(chart))
    } else {
        ("legend", plot.range().end, legend(chart))
    };
    let old = child(container, tag).map_or(at..at, |n| n.range());
    let replacement = with_prefix(container, &new);
    let mut result = raw.to_owned();
    result.replace_range(old, &replacement);
    Some(result)
}

/// A change of a map leaves its projection, its area and everything else that is not known
/// here as it was. Only the places of regions that are not on it any more are forgotten.
pub(crate) fn set_map(raw: &str, old: &ChartModel, new: &ChartModel) -> Option<String> {
    const ORDER: [&str; 10] = [
        "tx",
        "spPr",
        "valueColors",
        "valueColorPositions",
        "dataPt",
        "dataLabels",
        "dataId",
        "layoutPr",
        "axisId",
        "extLst",
    ];
    let doc = Document::parse(raw).ok()?;
    let root = doc.root_element();
    let node = series(root).next()?;
    let (s, before) = (new.series.first()?, old.series.first()?);
    let mut edits = Vec::new();
    let rank = |name: &str| ORDER.iter().position(|n| *n == name);
    let place = |name: &str| {
        let next = node
            .children()
            .filter(Node::is_element)
            .find(|n| rank(n.tag_name().name()) >= rank(name))?;
        let range = next.range();
        Some(match next.has_tag_name(name) {
            true => range,
            false => range.start..range.start,
        })
    };
    if (&s.name, &s.name_formula) != (&before.name, &before.name_formula) {
        let name = s.name.as_ref().map(|name| tx(name, &s.name_formula));
        edits.push((place("tx")?, with_prefix(node, &name.unwrap_or_default())));
    }
    if s.modern.map_colors != before.modern.map_colors {
        let mut range = place("valueColors")?;
        if let Some(positions) = child(node, "valueColorPositions") {
            range.end = positions.range().end;
        }
        let colors = map_colors_xml(s.modern.map_colors.unwrap_or(MAP_COLORS));
        edits.push((range, with_prefix(node, &colors)));
    }
    if new.look.labels != old.look.labels {
        let labels = if new.look.labels == Some(true) {
            LABELS
        } else {
            ""
        };
        edits.push((place("dataLabels")?, with_prefix(node, labels)));
    }
    let cells = |s: &ChartSeries| {
        (
            s.categories_formula.clone(),
            s.values_formula.clone(),
            s.modern.map_classes.is_some(),
        )
    };
    if cells(s) != cells(before) {
        let own = data(root).remove(id(node)?)?;
        let dims = || {
            own.children()
                .filter(|n| n.has_tag_name("strDim") || n.has_tag_name("numDim"))
        };
        let range = dims().next()?.range().start..dims().next_back()?.range().end;
        edits.push((range, with_prefix(own, &data_xml(new.kind, s))));
        let places = node.descendants().find(|n| n.has_tag_name("geoCache"));
        edits.extend(places.map(|n| (n.range(), String::new())));
    }
    Some(crate::drawing_shift::apply_edits(raw, edits))
}

fn with_prefix(parent: Node<'_, '_>, xml: &str) -> String {
    let prefix = parent
        .lookup_prefix(CX)
        .map_or(String::new(), |p| format!("{p}:"));
    xml.replace("<cx:", &format!("<{prefix}"))
        .replace("</cx:", &format!("</{prefix}"))
}
