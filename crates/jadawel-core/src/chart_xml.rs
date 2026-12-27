// SPDX-License-Identifier: MPL-2.0
//! Changes in the file of a chart. Each one touches only the elements that it is about, so
//! that whatever is not known here stays as it was.
use crate::{
    chart_look::{across, chart_node, child, groups, LegendPlace},
    chart_parts::{
        escape, fade, name_xml, own_color, reference, rgb, series_look, series_xml, slice_xml,
    },
    drawing_shift::{apply_edits, Edits},
    model::{ChartKind, ChartSeries, Color},
    table_xml::escape_xml_attr,
    JadawelError, Result,
};
use roxmltree::{Document, Node};
use std::collections::BTreeMap;

const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

// The order in which the elements have to be. Excel calls a file with another one damaged.
const CHART: &[&str] = &[
    "title",
    "autoTitleDeleted",
    "pivotFmts",
    "view3D",
    "floor",
    "sideWall",
    "backWall",
    "plotArea",
    "legend",
    "plotVisOnly",
    "dispBlanksAs",
    "showDLblsOverMax",
    "extLst",
];
const TITLE: &[&str] = &["tx", "layout", "overlay", "spPr", "txPr", "extLst"];
const LEGEND: &[&str] = &[
    "legendPos",
    "legendEntry",
    "layout",
    "overlay",
    "spPr",
    "txPr",
    "extLst",
];
const AXIS: &[&str] = &[
    "axId",
    "scaling",
    "delete",
    "axPos",
    "majorGridlines",
    "minorGridlines",
    "title",
    "numFmt",
    "majorTickMark",
    "minorTickMark",
    "tickLblPos",
    "spPr",
    "txPr",
    "crossAx",
    "crosses",
    "crossesAt",
    "crossBetween",
    "auto",
    "lblAlgn",
    "lblOffset",
    "baseTimeUnit",
    "majorUnit",
    "majorTimeUnit",
    "minorUnit",
    "minorTimeUnit",
    "tickLblSkip",
    "tickMarkSkip",
    "noMultiLvlLbl",
    "dispUnits",
    "extLst",
];
const SCALING: &[&str] = &["logBase", "orientation", "max", "min", "extLst"];
const SERIES: &[&str] = &[
    "idx",
    "order",
    "tx",
    "spPr",
    "invertIfNegative",
    "pictureOptions",
    "marker",
    "explosion",
    "dPt",
    "dLbls",
    "trendline",
    "errBars",
    "cat",
    "val",
    "xVal",
    "yVal",
    "bubbleSize",
    "bubble3D",
    "smooth",
    "shape",
    "extLst",
];
const LABELS: &[&str] = &[
    "dLbl",
    "delete",
    "numFmt",
    "spPr",
    "txPr",
    "dLblPos",
    "showLegendKey",
    "showVal",
    "showCatName",
    "showSerName",
    "showPercent",
    "showBubbleSize",
    "separator",
    "showLeaderLines",
    "leaderLines",
    "extLst",
];
const SHAPE: &[&str] = &[
    "xfrm",
    "custGeom",
    "prstGeom",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
    "ln",
    "effectLst",
    "effectDag",
    "scene3d",
    "sp3d",
    "extLst",
];
const FILLS: &[&str] = &[
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
];

fn damaged() -> JadawelError {
    JadawelError::MalformedContent("This chart cannot be changed.".into())
}

/// Collect changes in `xml` and make them. `None` if something is not there.
fn edit(
    xml: &mut String,
    find: impl FnOnce(&Document<'_>, &mut Edits) -> Option<()>,
) -> Result<()> {
    let mut edits = Edits::new();
    {
        let doc = Document::parse(xml).map_err(|_| damaged())?;
        find(&doc, &mut edits).ok_or_else(damaged)?;
    }
    if !edits.is_empty() {
        *xml = apply_edits(xml, edits);
    }
    Ok(())
}

fn source<'i>(node: Node<'_, 'i>) -> &'i str {
    &node.document().input_text()[node.range()]
}

/// The name of an element with its prefix.
fn tag<'i>(node: Node<'_, 'i>) -> &'i str {
    let text = &source(node)[1..];
    let end = text.find(|c: char| c.is_whitespace() || matches!(c, '/' | '>'));
    &text[..end.unwrap_or(text.len())]
}

/// A namespace as an attribute, `xmlns:c` or `xmlns`, and what it stands for.
type Names = Vec<(String, String)>;

/// The namespaces at `from` that are others at `to`, for elements that move there.
fn names_of(from: Node<'_, '_>, to: Node<'_, '_>) -> Names {
    from.namespaces()
        .filter(|ns| ns.name() != Some("xml"))
        .filter(|ns| to.lookup_namespace_uri(ns.name()) != Some(ns.uri()))
        .map(|ns| {
            let name = ns
                .name()
                .map_or("xmlns".into(), |name| format!("xmlns:{name}"));
            (name, ns.uri().to_owned())
        })
        .collect()
}

/// New elements are written with the prefixes `c` and `a`. Where the file has others, the
/// first element says what they are.
fn fit(at: Node<'_, '_>, new: &str) -> String {
    declare(new, &own_names(at))
}

fn own_names(at: Node<'_, '_>) -> Names {
    let own = [("c", C), ("a", A)].into_iter();
    own.filter(|(prefix, uri)| at.lookup_namespace_uri(Some(*prefix)) != Some(*uri))
        .map(|(prefix, uri)| (format!("xmlns:{prefix}"), uri.to_owned()))
        .collect()
}

/// The source of an element for a place at `to`, where other namespaces may be known.
fn copied(node: Node<'_, '_>, to: Node<'_, '_>) -> String {
    declare(source(node), &names_of(node, to))
}

/// The length of the tag, the comment or the like at the start.
fn piece_len(xml: &str) -> usize {
    for (start, end) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
        if xml.starts_with(start) {
            return xml.find(end).map_or(xml.len(), |at| at + end.len());
        }
    }
    crate::keep::tag_len(xml)
}

/// Say what the namespaces are in each element of `new` that has no other one around it.
fn declare(new: &str, names: &[(String, String)]) -> String {
    if names.is_empty() {
        return new.to_owned();
    }
    // Several elements can stand side by side.
    let mut out = String::with_capacity(new.len() + 64);
    let mut depth = 0i32;
    let mut rest = new;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let (piece, after) = rest.split_at(piece_len(rest));
        rest = after;
        if piece.starts_with("<!") || piece.starts_with("<?") {
            out.push_str(piece);
            continue;
        }
        if piece.starts_with("</") {
            depth -= 1;
            out.push_str(piece);
            continue;
        }
        if depth == 0 {
            let end = piece.find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'));
            let (name, attributes) = piece.split_at(end.unwrap_or(piece.len()));
            out.push_str(name);
            for (name, uri) in names
                .iter()
                .filter(|(name, _)| !crate::keep::declares(piece, name))
            {
                out += &format!(r#" {name}="{}""#, escape_xml_attr(uri));
            }
            out.push_str(attributes);
        } else {
            out.push_str(piece);
        }
        depth += i32::from(!piece.ends_with("/>"));
    }
    out.push_str(rest);
    out
}

/// Where an element with this name belongs among the others.
fn rank(order: &[&str], name: &str) -> usize {
    let found = order.iter().position(|n| *n == name);
    found.unwrap_or(order.len())
}

/// Replace, add or remove the child `name`. Only one change of a node at a time.
fn put(parent: Node<'_, '_>, order: &[&str], name: &str, new: Option<&str>, edits: &mut Edits) {
    let new = new.map(|new| fit(parent, new));
    match (child(parent, name), new) {
        (Some(old), new) => edits.push((old.range(), new.unwrap_or_default())),
        (None, None) => {}
        (None, Some(new)) => {
            let own = rank(order, name);
            let mut children = parent.children().filter(Node::is_element);
            let next = children.find(|n| rank(order, n.tag_name().name()) > own);
            let range = parent.range();
            if let Some(next) = next {
                let at = next.range().start;
                edits.push((at..at, new));
            } else if let Some(open) = source(parent).strip_suffix("/>") {
                let text = format!("{open}>{new}</{}>", tag(parent));
                edits.push((range, text));
            } else if let Some(end) = source(parent).rfind("</") {
                let at = range.start + end;
                edits.push((at..at, new));
            }
        }
    }
}

/// An element again with some of its children replaced, added or left out.
fn rebuilt(node: Node<'_, '_>, order: &[&str], changes: &[(&str, String)]) -> String {
    let text = source(node);
    let name = tag(node);
    let open = &text[..crate::keep::tag_len(text)];
    let open = open.trim_end_matches('>').trim_end_matches('/');
    let mut parts: Vec<(usize, String)> = node
        .children()
        .filter(Node::is_element)
        .filter(|n| !changes.iter().any(|(name, _)| *name == n.tag_name().name()))
        .map(|n| (rank(order, n.tag_name().name()), source(n).to_owned()))
        .collect();
    let new = changes.iter().filter(|(_, new)| !new.is_empty());
    parts.extend(new.map(|(name, new)| (rank(order, name), fit(node, new))));
    parts.sort_by_key(|(rank, _)| *rank);
    let inner: String = parts.into_iter().map(|(_, text)| text).collect();
    format!("{open}>{inner}</{name}>")
}

fn value(name: &str, value: impl std::fmt::Display) -> String {
    format!(r#"<c:{name} val="{value}"/>"#)
}

fn plot<'a, 'i>(doc: &'a Document<'i>) -> Option<Node<'a, 'i>> {
    child(chart_node(doc)?, "plotArea")
}

/// The group of series, if there is only one.
fn group<'a, 'i>(doc: &'a Document<'i>) -> Option<Node<'a, 'i>> {
    let mut all = groups(plot(doc)?);
    let first = all.next()?;
    all.next().is_none().then_some(first)
}

fn all_series<'a, 'i>(group: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    group
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "ser")
}

/// What can be changed here, besides the title and the legend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Changeable {
    /// The type, the series and their colors.
    pub data: bool,
    /// The axes.
    pub axes: bool,
}

pub(crate) fn changeable(xml: &str) -> Changeable {
    let read = || {
        let doc = Document::parse(xml).ok()?;
        let plot = plot(&doc)?;
        let is_known = groups(plot).next().is_some()
            && groups(plot).all(|g| {
                matches!(
                    g.tag_name().name(),
                    "barChart"
                        | "areaChart"
                        | "lineChart"
                        | "pieChart"
                        | "scatterChart"
                        | "radarChart"
                        | "bubbleChart"
                        | "stockChart"
                        | "doughnutChart"
                        | "bar3DChart"
                        | "line3DChart"
                        | "area3DChart"
                        | "pie3DChart"
                        | "surfaceChart"
                        | "surface3DChart"
                ) && all_series(g).next().is_some()
            });
        // The data of a pivot chart comes from its table.
        let is_pivot = child(doc.root_element(), "pivotSource").is_some();
        let count = |name: &str| {
            let axes = plot.children().filter(|n| n.tag_name().name() == name);
            axes.count()
        };
        let categories = count("catAx") + count("dateAx");
        Some(Changeable {
            data: is_known && !is_pivot,
            axes: is_known && categories == 1 && count("valAx") == 1,
        })
    };
    read().unwrap_or_default()
}

fn title_xml(text: &str, is_upright: bool) -> String {
    let turn = if is_upright {
        r#" rot="-5400000" vert="horz""#
    } else {
        ""
    };
    format!(
        "<c:tx><c:rich><a:bodyPr{turn}/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></c:rich></c:tx>",
        escape(text)
    )
}

/// Change the title of the chart or of an axis. The look of its text stays.
fn put_title(
    parent: Node<'_, '_>,
    order: &[&str],
    text: Option<&str>,
    is_upright: bool,
    edits: &mut Edits,
) {
    let Some(text) = text else {
        return put(parent, order, "title", None, edits);
    };
    let new = title_xml(text, is_upright);
    let Some(title) = child(parent, "title") else {
        let new = format!(r#"<c:title>{new}<c:overlay val="0"/></c:title>"#);
        return put(parent, order, "title", Some(&new), edits);
    };
    let rich = child(title, "tx").and_then(|n| child(n, "rich"));
    let mut paragraphs = rich
        .iter()
        .flat_map(|n| n.children())
        .filter(|n| n.is_element() && n.tag_name().name() == "p")
        .collect::<Vec<_>>()
        .into_iter();
    let first = paragraphs.next();
    let run = first.and_then(|p| child(p, "r"));
    let (Some(first), Some(run), Some(old)) = (first, run, run.and_then(|r| child(r, "t"))) else {
        return put(title, TITLE, "tx", Some(&new), edits);
    };
    let name = tag(old);
    edits.push((old.range(), format!("<{name}>{}</{name}>", escape(text))));
    // The text is one piece now.
    let others = first.children().filter(|n| {
        n.is_element() && *n != run && matches!(n.tag_name().name(), "r" | "br" | "fld")
    });
    edits.extend(others.map(|n| (n.range(), String::new())));
    edits.extend(paragraphs.map(|n| (n.range(), String::new())));
}

pub(crate) fn set_title(xml: &mut String, text: Option<&str>) -> Result<()> {
    edit(xml, |doc, edits| {
        put_title(chart_node(doc)?, CHART, text, false, edits);
        Some(())
    })?;
    // Otherwise Excel shows the name of a single series.
    let deleted = value("autoTitleDeleted", u8::from(text.is_none()));
    edit(xml, |doc, edits| {
        put(
            chart_node(doc)?,
            CHART,
            "autoTitleDeleted",
            Some(&deleted),
            edits,
        );
        Some(())
    })
}

pub(crate) fn set_legend(xml: &mut String, place: LegendPlace) -> Result<()> {
    let at = match place {
        LegendPlace::Hidden => {
            return edit(xml, |doc, edits| {
                put(chart_node(doc)?, CHART, "legend", None, edits);
                Some(())
            })
        }
        LegendPlace::Top => "t",
        LegendPlace::Left => "l",
        LegendPlace::Right => "r",
        LegendPlace::Bottom | LegendPlace::Auto => "b",
    };
    let at = value("legendPos", at);
    edit(xml, |doc, edits| {
        let chart = chart_node(doc)?;
        match child(chart, "legend") {
            Some(legend) => put(legend, LEGEND, "legendPos", Some(&at), edits),
            None => {
                let new = format!(r#"<c:legend>{at}<c:overlay val="0"/></c:legend>"#);
                put(chart, CHART, "legend", Some(&new), edits);
            }
        }
        Some(())
    })?;
    // A place of its own would win over the side.
    edit(xml, |doc, edits| {
        put(
            child(chart_node(doc)?, "legend")?,
            LEGEND,
            "layout",
            None,
            edits,
        );
        Some(())
    })
}

fn format_xml(code: Option<&str>) -> String {
    let (code, is_linked) = match code {
        Some(code) => (escape_xml_attr(code), 0),
        None => ("General".to_owned(), 1),
    };
    format!(r#"<c:numFmt formatCode="{code}" sourceLinked="{is_linked}"/>"#)
}

fn labels_xml(is_pie: bool, format: Option<&str>) -> String {
    let format = format.filter(|_| !is_pie);
    let format = format.map(|code| format_xml(Some(code)));
    let (value, percent) = (u8::from(!is_pie), u8::from(is_pie));
    format!(
        r#"<c:dLbls>{}<c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr><c:showLegendKey val="0"/><c:showVal val="{value}"/><c:showCatName val="0"/><c:showSerName val="0"/><c:showPercent val="{percent}"/><c:showBubbleSize val="0"/></c:dLbls>"#,
        format.unwrap_or_default()
    )
}

/// Show or hide the values at the points, or the percentages of a pie.
pub(crate) fn set_labels(xml: &mut String, shows: bool, format: Option<&str>) -> Result<()> {
    edit(xml, |doc, edits| {
        for group in groups(plot(doc)?) {
            let is_pie = group.tag_name().name() == "pieChart";
            if !shows {
                // Those of a series win over those of the group.
                for node in all_series(group).chain([group]) {
                    put(node, SERIES, "dLbls", None, edits);
                }
                continue;
            }
            let shown = if is_pie { "showPercent" } else { "showVal" };
            let new = labels_xml(is_pie, format);
            for series in all_series(group) {
                let old = child(series, "dLbls").filter(|n| child(*n, "delete").is_none());
                match old {
                    Some(old) => put(old, LABELS, shown, Some(&value(shown, 1)), edits),
                    None => put(series, SERIES, "dLbls", Some(&new), edits),
                }
            }
        }
        Some(())
    })
}

fn value_axis<'a, 'i>(doc: &'a Document<'i>) -> Option<Node<'a, 'i>> {
    child(plot(doc)?, "valAx")
}

/// The axis with the values, or that with the categories.
fn axis<'a, 'i>(doc: &'a Document<'i>, is_up: bool) -> Option<Node<'a, 'i>> {
    match is_up {
        true => value_axis(doc),
        false => across(plot(doc)?),
    }
}

fn set_in_axis(xml: &mut String, is_up: bool, name: &str, new: Option<&str>) -> Result<()> {
    edit(xml, |doc, edits| {
        put(axis(doc, is_up)?, AXIS, name, new, edits);
        Some(())
    })
}

/// Say that an axis is there. Without a word about it, Excel leaves it out.
fn keep_axes(xml: &mut String) -> Result<()> {
    for is_up in [false, true] {
        edit(xml, |doc, edits| {
            let axis = axis(doc, is_up)?;
            if child(axis, "delete").is_none() {
                put(axis, AXIS, "delete", Some(&value("delete", 0)), edits);
            }
            Some(())
        })?;
    }
    Ok(())
}

pub(crate) fn show_axis(xml: &mut String, is_up: bool, shows: bool) -> Result<()> {
    keep_axes(xml)?;
    set_in_axis(
        xml,
        is_up,
        "delete",
        Some(&value("delete", u8::from(!shows))),
    )
}

pub(crate) fn set_axis_title(xml: &mut String, is_up: bool, text: Option<&str>) -> Result<()> {
    keep_axes(xml)?;
    edit(xml, |doc, edits| {
        put_title(axis(doc, is_up)?, AXIS, text, is_up, edits);
        Some(())
    })
}

pub(crate) fn set_grid(xml: &mut String, shows: bool) -> Result<()> {
    keep_axes(xml)?;
    let new = shows.then_some("<c:majorGridlines/>");
    set_in_axis(xml, true, "majorGridlines", new)
}

/// Something in the element that says where an axis begins, ends and in which direction it
/// goes.
fn set_scaling(xml: &mut String, is_up: bool, name: &str, new: Option<&str>) -> Result<()> {
    edit(xml, |doc, edits| {
        let axis = axis(doc, is_up)?;
        match (child(axis, "scaling"), new) {
            (Some(scaling), _) => put(scaling, SCALING, name, new, edits),
            (None, Some(new)) => {
                let new = format!("<c:scaling>{new}</c:scaling>");
                put(axis, AXIS, "scaling", Some(&new), edits);
            }
            (None, None) => {}
        }
        Some(())
    })
}

pub(crate) fn set_scale(
    xml: &mut String,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
) -> Result<()> {
    keep_axes(xml)?;
    for (name, new) in [("min", min), ("max", max)] {
        set_scaling(xml, true, name, new.map(|n| value(name, n)).as_deref())?;
    }
    let step = step.map(|n| value("majorUnit", n));
    set_in_axis(xml, true, "majorUnit", step.as_deref())
}

/// Let the categories begin on the right, with the values beside the first one.
pub(crate) fn set_from_right(xml: &mut String, from_right: bool) -> Result<()> {
    keep_axes(xml)?;
    let (direction, side) = match from_right {
        true => ("maxMin", "r"),
        false => ("minMax", "l"),
    };
    let bars = {
        let doc = Document::parse(xml).map_err(|_| damaged())?;
        group(&doc)
            .and_then(|g| child(g, "barDir"))
            .and_then(|n| n.attribute("val"))
            == Some("bar")
    };
    if bars {
        set_in_axis(xml, false, "axPos", Some(&value("axPos", side)))?;
    }
    set_scaling(
        xml,
        bars,
        "orientation",
        Some(&value("orientation", direction)),
    )?;
    // A chart with bars has its values at the bottom.
    let is_beside = {
        let doc = Document::parse(xml).map_err(|_| damaged())?;
        let side = value_axis(&doc).and_then(|n| child(n, "axPos"));
        !matches!(side.and_then(|n| n.attribute("val")), Some("t" | "b"))
    };
    if is_beside {
        set_in_axis(xml, true, "axPos", Some(&value("axPos", side)))?;
    }
    Ok(())
}

/// The format of the numbers on the axis and at the points. `None`: as in the cells.
pub(crate) fn set_format(xml: &mut String, code: Option<&str>) -> Result<()> {
    keep_axes(xml)?;
    let new = format_xml(code);
    set_in_axis(xml, true, "numFmt", Some(&new))?;
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let labels = all_series(group).chain([group]);
        for labels in labels.filter_map(|n| child(n, "dLbls")) {
            if child(labels, "delete").is_none() {
                put(labels, LABELS, "numFmt", Some(&new), edits);
            }
        }
        Some(())
    })
}

/// The color of a series or a slice as the file has it.
fn color_of(node: Node<'_, '_>) -> Option<String> {
    let shape = child(node, "spPr")?;
    let color = shape.descendants().find(|n| {
        n.is_element()
            && matches!(
                n.tag_name().name(),
                "srgbClr" | "schemeClr" | "sysClr" | "prstClr"
            )
    })?;
    // Without what makes it fade.
    let attribute = color.attribute("val")?;
    let name = color.tag_name().name();
    let inner: String = color
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() != "alpha")
        .filter_map(|n| {
            let value = escape_xml_attr(n.attribute("val")?);
            Some(format!(r#"<a:{} val="{value}"/>"#, n.tag_name().name()))
        })
        .collect();
    let last = color.attribute("lastClr").map(escape_xml_attr);
    let last = last.map(|last| format!(r#" lastClr="{last}""#));
    let open = format!(
        r#"<a:{name} val="{}"{}"#,
        escape_xml_attr(attribute),
        last.unwrap_or_default()
    );
    Some(match inner.is_empty() {
        true => format!("{open}/>"),
        false => format!("{open}>{inner}</a:{name}>"),
    })
}

/// Give an outline or an area another color.
fn put_fill(shape: Node<'_, '_>, fill: &str, edits: &mut Edits) {
    let old = shape
        .children()
        .find(|n| n.is_element() && FILLS.contains(&n.tag_name().name()));
    match old {
        Some(old) => edits.push((old.range(), fit(shape, fill))),
        None => put(shape, SHAPE, "solidFill", Some(fill), edits),
    }
}

/// Another color for the series `index`, or for the slice `index` of a pie.
pub(crate) fn set_color(xml: &mut String, index: usize, color: Color) -> Result<()> {
    let color = format!(r#"<a:srgbClr val="{}"/>"#, rgb(color));
    let fill = format!("<a:solidFill>{color}</a:solidFill>");
    edit(xml, |doc, edits| {
        let mut before = 0;
        let group = groups(plot(doc)?).find(|g| {
            let end = before + all_series(*g).count();
            if g.has_tag_name("pieChart") || index < end {
                return true;
            }
            before = end;
            false
        })?;
        let index = index - before;
        if group.tag_name().name() == "pieChart" {
            let series = all_series(group).next()?;
            let number = |n: Node<'_, '_>| -> Option<usize> {
                child(n, "idx")?.attribute("val")?.parse().ok()
            };
            let mut slices = series
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "dPt");
            let new = slice_xml(index, &fill);
            match slices.find(|n| number(*n) >= Some(index)) {
                Some(slice) if number(slice) == Some(index) => match child(slice, "spPr") {
                    Some(shape) => put_fill(shape, &fill, edits),
                    None => edits.push((slice.range(), fit(series, &new))),
                },
                Some(next) => {
                    let at = next.range().start;
                    edits.push((at..at, fit(series, &new)));
                }
                None => {
                    // After the last slice that has a color.
                    let after = series
                        .children()
                        .filter(Node::is_element)
                        .find(|n| rank(SERIES, n.tag_name().name()) > rank(SERIES, "dPt"))?;
                    let at = after.range().start;
                    edits.push((at..at, fit(series, &new)));
                }
            }
            return Some(());
        }
        let series = all_series(group).nth(index)?;
        let kind = kind_of(group)?;
        let Some(shape) = child(series, "spPr") else {
            let look = series_look(kind, &color);
            let end = look.find("</c:spPr>")? + "</c:spPr>".len();
            put(series, SERIES, "spPr", Some(&look[..end]), edits);
            return Some(());
        };
        let line = child(shape, "ln");
        if kind == ChartKind::Line {
            match line {
                Some(line) => {
                    let old = line
                        .children()
                        .find(|n| n.is_element() && FILLS.contains(&n.tag_name().name()));
                    match old {
                        Some(old) => edits.push((old.range(), fit(line, &fill))),
                        None => {
                            let new = format!("<a:ln w=\"28575\">{fill}</a:ln>");
                            edits.push((line.range(), fit(shape, &new)));
                        }
                    }
                }
                None => {
                    let new = format!("<a:ln w=\"28575\">{fill}</a:ln>");
                    put(shape, SHAPE, "ln", Some(&new), edits);
                }
            }
            if let Some(points) = child(series, "marker").and_then(|n| child(n, "spPr")) {
                put_fill(points, &fill, edits);
            }
            return Some(());
        }
        let fades = child(shape, "gradFill").is_some();
        let area = if fades { fade(&color) } else { fill.clone() };
        put_fill(shape, &area, edits);
        // The outline of an area has its color too. Without one, there is nothing to change.
        let outline = line.filter(|_| kind == ChartKind::Area);
        if let Some(old) = outline.and_then(|line| child(line, "solidFill")) {
            edits.push((old.range(), fit(old, &fill)));
        }
        Some(())
    })
}

fn kind_of(group: Node<'_, '_>) -> Option<ChartKind> {
    Some(match group.tag_name().name() {
        "barChart" => ChartKind::Column,
        "lineChart" => ChartKind::Line,
        "areaChart" => ChartKind::Area,
        "scatterChart" => ChartKind::Scatter,
        "radarChart" => ChartKind::Radar,
        "bubbleChart" => ChartKind::Bubble,
        "doughnutChart" => ChartKind::Doughnut,
        "stockChart" => ChartKind::StockOhlc,
        "pieChart" => ChartKind::Pie,
        _ => return None,
    })
}

/// The labels of a series for another kind of chart. Each kind has places of its own for them.
fn labels_without_place(labels: Node<'_, '_>) -> String {
    let start = labels.range().start;
    let places = labels
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "dLblPos");
    let edits: Edits = places
        .map(|n| {
            let range = n.range();
            (range.start - start..range.end - start, String::new())
        })
        .collect();
    match edits.is_empty() {
        true => source(labels).to_owned(),
        false => apply_edits(source(labels), edits),
    }
}

/// The width and the dashes of the line of a series, in the look that it gets.
fn with_old_line(look: &str, series: Node<'_, '_>) -> String {
    let line = child(series, "spPr").and_then(|n| child(n, "ln"));
    let Some(line) = line else {
        return look.to_owned();
    };
    let mut look = look.to_owned();
    let width = line.attribute("w").and_then(|w| w.parse::<u32>().ok());
    if let Some(width) = width {
        look = look.replacen(r#"<a:ln w="21431">"#, &format!(r#"<a:ln w="{width}">"#), 1);
    }
    let dash = child(line, "prstDash").and_then(|n| n.attribute("val"));
    if let Some(dash) = dash.filter(|dash| dash.chars().all(char::is_alphanumeric)) {
        let dash = format!(r#"<a:prstDash val="{dash}"/>"#);
        // It comes after the color, and before the corners.
        let end = look.find("<a:round/>").or_else(|| look.find("</a:ln>"));
        look.insert_str(end.unwrap_or(look.len()), &dash);
    }
    look
}

/// Bars have their categories on the left, and the others have them below.
fn stand_axes_up(plot: Node<'_, '_>, edits: &mut Edits) {
    for (axis, side) in [("catAx", "b"), ("dateAx", "b"), ("valAx", "l")] {
        if let Some(axis) = child(plot, axis) {
            put(axis, AXIS, "axPos", Some(&value("axPos", side)), edits);
        }
    }
}

/// They are the same kind to the file, so everything else about them can stay.
fn bars_to_columns(group: Node<'_, '_>, edits: &mut Edits) -> Option<()> {
    let direction = value("barDir", "col");
    put(group, &["barDir"], "barDir", Some(&direction), edits);
    stand_axes_up(group.parent()?, edits);
    Some(())
}

/// Make it another kind of chart, with the same series in the same colors.
pub(crate) fn replace_plot(xml: &mut String, new: &str) -> Result<()> {
    edit(xml, |doc, edits| {
        let old = plot(doc)?;
        edits.push((old.range(), fit(old.parent()?, new)));
        Some(())
    })
}
pub(crate) fn analysis(xml: &mut String, index: usize, tag: &str, new: Option<&str>) -> Result<()> {
    edit(xml, |doc, edits| {
        let area = plot(doc)?;
        if tag == "dTable" {
            put(
                area,
                &[
                    "layout",
                    "barChart",
                    "lineChart",
                    "pieChart",
                    "areaChart",
                    "scatterChart",
                    "doughnutChart",
                    "radarChart",
                    "bubbleChart",
                    "stockChart",
                    "bar3DChart",
                    "line3DChart",
                    "pie3DChart",
                    "area3DChart",
                    "surfaceChart",
                    "surface3DChart",
                    "catAx",
                    "dateAx",
                    "valAx",
                    "serAx",
                    "dTable",
                    "spPr",
                    "extLst",
                ],
                tag,
                new,
                edits,
            );
        } else {
            let ser = groups(area).flat_map(all_series).nth(index)?;
            put(ser, SERIES, tag, new, edits);
        }
        Some(())
    })
}
pub(crate) fn set_kind(
    xml: &mut String,
    kind: ChartKind,
    series: &[ChartSeries],
    from_right: bool,
) -> Result<()> {
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let old_kind = kind_of(group)?;
        let setting = |name: &str| child(group, name).and_then(|n| n.attribute("val"));
        let is_bar = old_kind == ChartKind::Column && setting("barDir") == Some("bar");
        if old_kind == kind {
            if is_bar {
                bars_to_columns(group, edits)?;
            }
            return Some(());
        }
        let stacked = setting("grouping").filter(|g| matches!(*g, "stacked" | "percentStacked"));
        let is_column = kind == ChartKind::Column;
        let options = match kind {
            ChartKind::Pie => value("varyColors", 1),
            _ => {
                let plain = if is_column { "clustered" } else { "standard" };
                let grouping = value("grouping", stacked.unwrap_or(plain));
                let direction = if is_column {
                    value("barDir", "col")
                } else {
                    String::new()
                };
                format!("{direction}{grouping}{}", value("varyColors", 0))
            }
        };
        let (name, end) = match kind {
            ChartKind::Pie => ("pieChart", value("firstSliceAng", 0)),
            ChartKind::Line => ("lineChart", value("marker", 1)),
            ChartKind::Area => ("areaChart", String::new()),
            ChartKind::Column => {
                let overlap = stacked.map(|_| value("overlap", 100));
                let gap = value("gapWidth", 67);
                ("barChart", format!("{gap}{}", overlap.unwrap_or_default()))
            }
            _ => return None,
        };
        let mut new = format!("<c:{name}>{options}");
        let shows = |of: Node<'_, '_>| {
            let labels = child(of, "dLbls").filter(|n| child(*n, "delete").is_none());
            labels.is_some_and(|labels| {
                ["showVal", "showPercent"].iter().any(|name| {
                    let value = child(labels, name).and_then(|n| n.attribute("val"));
                    matches!(value, Some("1" | "true"))
                })
            })
        };
        let format = value_axis(doc).and_then(|n| child(n, "numFmt"));
        let format = format
            .filter(|n| matches!(n.attribute("sourceLinked"), Some("0" | "false")))
            .and_then(|n| n.attribute("formatCode"));
        for (at, node) in all_series(group).enumerate() {
            let color = color_of(node).filter(|_| old_kind != ChartKind::Pie);
            let color = color.unwrap_or_else(|| own_color(at, false));
            let mut changes: Vec<(&str, String)> = [
                "spPr",
                "marker",
                "invertIfNegative",
                "pictureOptions",
                "explosion",
                "dPt",
                "dLbls",
                "smooth",
                "shape",
            ]
            .map(|name| (name, String::new()))
            .into();
            if matches!(kind, ChartKind::Pie) {
                // It has neither.
                changes.push(("trendline", String::new()));
                changes.push(("errBars", String::new()));
                let count = series.get(at).map_or(0, |s| s.cached_values.len());
                let slices = (0..count).map(|i| {
                    let fill = format!("<a:solidFill>{}</a:solidFill>", own_color(i, true));
                    slice_xml(i, &fill)
                });
                changes.push(("dPt", slices.collect()));
            } else {
                let mut look = series_look(kind, &color);
                let has_line = |kind| matches!(kind, ChartKind::Line | ChartKind::Area);
                if has_line(kind) && has_line(old_kind) {
                    look = with_old_line(&look, node);
                }
                let end = look.find("</c:spPr>").map_or(0, |end| end + 9);
                changes.push(("spPr", look[..end].to_owned()));
                changes.push(("marker", look[end..].to_owned()));
            }
            let had_pie = old_kind == ChartKind::Pie || kind == ChartKind::Pie;
            if let Some(labels) = child(node, "dLbls").filter(|_| !had_pie) {
                changes.push(("dLbls", labels_without_place(labels)));
            } else if shows(node) || shows(group) {
                changes.push(("dLbls", labels_xml(kind == ChartKind::Pie, format)));
            }
            // Columns have a setting there that others do not know.
            let extra = child(node, "extLst").map(source);
            if extra.is_some_and(|text| text.contains("invertSolidFillFmt")) {
                changes.push(("extLst", String::new()));
            }
            new += &rebuilt(node, SERIES, &changes);
        }
        new += &end;
        let ids = group
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "axId");
        let ids: String = ids.map(source).collect();
        let plot = group.parent()?;
        let is_pie = kind == ChartKind::Pie;
        if !is_pie {
            new += match ids.is_empty() {
                true => r#"<c:axId val="1"/><c:axId val="2"/>"#,
                false => &ids,
            };
        }
        new += &format!("</c:{name}>");
        if old_kind == ChartKind::Pie {
            let (direction, side) = match from_right {
                true => ("maxMin", "r"),
                false => ("minMax", "l"),
            };
            new += &format!(
                r#"<c:catAx><c:axId val="1"/><c:scaling><c:orientation val="{direction}"/></c:scaling><c:delete val="0"/><c:axPos val="b"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{side}"/><c:majorGridlines/>{}<c:crossAx val="1"/><c:crosses val="autoZero"/><c:crossBetween val="between"/></c:valAx>"#,
                format_xml(None)
            );
        }
        if is_pie || old_kind == ChartKind::Pie {
            // The legend of a pie is about its slices, and that of the others about the series.
            put_entries(doc, edits, |_| None);
        }
        // The old elements may have been written with other prefixes.
        let mut names = own_names(plot);
        // Those that the old group declared for the series in it.
        for (name, uri) in names_of(group, plot) {
            if !names.iter().any(|(own, _)| *own == name) {
                names.push((name, uri));
            }
        }
        edits.push((group.range(), declare(&new, &names)));
        if is_pie {
            let axes = plot
                .children()
                .filter(|n| n.is_element() && n.tag_name().name().ends_with("Ax"));
            edits.extend(axes.map(|n| (n.range(), String::new())));
        } else {
            if is_bar {
                stand_axes_up(plot, edits);
            }
            // An area can start on the axis. The first and the last column would be cut there.
            if let Some(axis) = value_axis(doc).filter(|_| is_column) {
                let between = value("crossBetween", "between");
                put(axis, AXIS, "crossBetween", Some(&between), edits);
            }
        }
        Some(())
    })
}

/// Which cells a series is about. `None` leaves what is there.
#[derive(Default)]
pub(crate) struct Cells {
    pub name: bool,
    pub categories: bool,
    pub values: bool,
}

fn changes_of(new: &ChartSeries, what: &Cells, format: &str) -> Vec<(&'static str, String)> {
    let mut changes = Vec::new();
    if what.name {
        changes.push(("tx", name_xml(new).unwrap_or_default()));
    }
    if new.group.xy() {
        if what.categories {
            changes.push(("xVal", crate::chart_parts::xy_ref(new, false, format)));
        }
        if what.values {
            changes.push(("yVal", crate::chart_parts::xy_ref(new, true, format)));
        }
        return changes;
    }
    if what.categories {
        let has = new.categories_formula.is_some() || !new.cached_categories.is_empty();
        let cells = has.then(|| reference(new, false, format));
        changes.push(("cat", cells.unwrap_or_default()));
    }
    if what.values {
        changes.push(("val", reference(new, true, format)));
    }
    changes
}

/// Whether two formulas name the same cells. Only some need quotes around the sheet.
fn is_same_place(one: &str, other: &str) -> bool {
    let parts = |formula: &str| {
        let (sheet, cells) = formula.rsplit_once('!').unwrap_or(("", formula));
        let inner = sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
        let sheet = inner.map_or(sheet.to_owned(), |s| s.replace("''", "'"));
        (sheet, cells.to_owned())
    };
    parts(one) == parts(other)
}

/// The cells with the names of the points.
fn categories_of(series: Node<'_, '_>) -> Option<String> {
    let cells = child(series, "cat")?
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "f")?;
    Some(cells.text()?.trim().to_owned())
}

/// Let one series show other cells or have another name.
pub(crate) fn set_series(
    xml: &mut String,
    index: usize,
    new: &ChartSeries,
    what: &Cells,
    format: &str,
) -> Result<()> {
    edit(xml, |doc, edits| {
        let node = groups(plot(doc)?).flat_map(all_series).nth(index)?;
        let changes = changes_of(new, what, format);
        edits.push((node.range(), rebuilt(node, SERIES, &changes)));
        Some(())
    })
}

/// Show these series. The first ones look as those that were there.
pub(crate) fn set_all_series(xml: &mut String, new: &[ChartSeries], format: &str) -> Result<()> {
    let all = Cells {
        name: true,
        categories: true,
        values: true,
    };
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let kind = kind_of(group)?;
        let old: Vec<_> = all_series(group).collect();
        for (node, series) in old.iter().zip(new) {
            let mut changes = changes_of(series, &all, format);
            // Dates, numbers and names in several rows stay so if the cells are the same.
            let cells = categories_of(*node).zip(series.categories_formula.as_ref());
            if cells.is_some_and(|(old, new)| is_same_place(&old, new)) {
                changes.retain(|(name, _)| *name != "cat");
            }
            edits.push((node.range(), rebuilt(*node, SERIES, &changes)));
        }
        let gone = old.iter().skip(new.len());
        edits.extend(gone.map(|n| (n.range(), String::new())));
        let now: Vec<_> = (0..new.len())
            .map(|at| Some(at).filter(|at| *at < old.len()))
            .collect();
        renumber_entries(doc, group, &now, edits);
        let last = old.last()?;
        let (mut id, mut order) = (next(&old, "idx"), next(&old, "order"));
        let mut added = String::new();
        for series in new.iter().skip(old.len()) {
            added += &fit(group, &series_xml(kind, id, order, series, format));
            id += 1;
            order += 1;
        }
        if !added.is_empty() {
            // The last one is replaced at the same time.
            let at = edits
                .iter()
                .rposition(|(range, _)| *range == last.range())?;
            edits[at].1 += &added;
        }
        Some(())
    })
}

/// One more than the largest number.
fn next(series: &[Node<'_, '_>], name: &str) -> usize {
    let numbers = series.iter().filter_map(|n| {
        let number = child(*n, name)?.attribute("val")?;
        number.parse::<u32>().ok()
    });
    numbers.max().map_or(0, |n| n as usize + 1)
}

pub(crate) fn add_series(xml: &mut String, new: &ChartSeries, format: &str) -> Result<()> {
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let old: Vec<_> = all_series(group).collect();
        let (id, order) = (next(&old, "idx"), next(&old, "order"));
        let text = series_xml(kind_of(group)?, id, order, new, format);
        // All series have the same categories, which can be dates or names in several rows.
        let own = reference(new, false, format);
        let old_names = child(*old.first()?, "cat").map(|cat| copied(cat, group));
        let text = text.replacen(&own, &old_names.unwrap_or_default(), 1);
        let at = old.last()?.range().end;
        edits.push((at..at, fit(group, &text)));
        let now: Vec<_> = (0..old.len()).map(Some).chain([None]).collect();
        renumber_entries(doc, group, &now, edits);
        Some(())
    })
}

/// The legend can leave out or format the name of one series, which it knows by its place.
fn put_entries(doc: &Document<'_>, edits: &mut Edits, place: impl Fn(u32) -> Option<u32>) {
    let legend = chart_node(doc).and_then(|chart| child(chart, "legend"));
    let entries = legend.into_iter().flat_map(|legend| legend.children());
    for entry in entries.filter(|n| n.is_element() && n.tag_name().name() == "legendEntry") {
        let at = child(entry, "idx").and_then(|n| n.attribute_node("val"));
        let Some((at, old)) = at.and_then(|at| Some((at, at.value().parse().ok()?))) else {
            continue;
        };
        match place(old) {
            Some(new) if new == old => {}
            Some(new) => edits.push((at.range_value(), new.to_string())),
            None => edits.push((entry.range(), String::new())),
        }
    }
}

/// Let the entries of the legend follow their series. `now` has the old place of each series
/// that there will be, or `None` for a new one. After the series, the legend counts their
/// trend lines. In a pie the entries are those of the slices.
fn renumber_entries(
    doc: &Document<'_>,
    group: Node<'_, '_>,
    now: &[Option<usize>],
    edits: &mut Edits,
) {
    if kind_of(group) == Some(ChartKind::Pie) {
        return;
    }
    let is_line = |n: &Node<'_, '_>| n.is_element() && n.tag_name().name() == "trendline";
    let mut end = all_series(group).count();
    let old: Vec<_> = all_series(group)
        .map(|series| {
            let first = end;
            end += series.children().filter(is_line).count();
            first..end
        })
        .collect();
    let mut places = BTreeMap::new();
    let mut next = now.len();
    for (at, from) in now.iter().enumerate() {
        let Some((from, lines)) = from.and_then(|from| Some((from, old.get(from)?))) else {
            continue;
        };
        places.insert(from, at);
        for line in lines.clone() {
            places.insert(line, next);
            next += 1;
        }
    }
    put_entries(doc, edits, |at| {
        // What is not known here stays.
        if at as usize >= end {
            return Some(at);
        }
        places.get(&(at as usize)).map(|place| *place as u32)
    });
}

pub(crate) fn remove_series(xml: &mut String, index: usize) -> Result<()> {
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let old: Vec<_> = all_series(group).collect();
        if old.len() < 2 {
            return None;
        }
        edits.push((old.get(index)?.range(), String::new()));
        let now = (0..old.len()).filter(|at| *at != index);
        let now: Vec<_> = now.map(Some).collect();
        renumber_entries(doc, group, &now, edits);
        Some(())
    })
}

/// Let a series change places with the one after it.
pub(crate) fn swap_series(xml: &mut String, index: usize) -> Result<()> {
    edit(xml, |doc, edits| {
        let group = group(doc)?;
        let mut pair = all_series(group).skip(index);
        let (first, second) = (pair.next()?, pair.next()?);
        let order = |from, to| child(from, "order").map(|n| copied(n, to));
        let (one, two) = (order(first, second), order(second, first));
        let with = |node, order: Option<String>| {
            rebuilt(node, SERIES, &[("order", order.unwrap_or_default())])
        };
        edits.push((first.range(), with(second, one)));
        edits.push((second.range(), with(first, two)));
        let mut now: Vec<_> = (0..all_series(group).count()).map(Some).collect();
        now.swap(index, index + 1);
        renumber_entries(doc, group, &now, edits);
        Some(())
    })
}
