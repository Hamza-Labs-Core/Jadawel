// SPDX-License-Identifier: MPL-2.0
//! How a chart looks besides its data: title, legend, labels and axes.
use crate::model::{ChartKind, Color};
use roxmltree::{Document, Node};

/// Where the names of the series, or of the slices of a pie, are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LegendPlace {
    /// Nothing says it, as in a chart that was just made.
    #[default]
    Auto,
    Hidden,
    Top,
    Bottom,
    Left,
    Right,
}

/// One axis of a chart.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxisLook {
    pub is_hidden: bool,
    pub title: Option<String>,
}

/// What the file says about the look of a chart. The default is what a chart has that was
/// just made.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChartLook {
    pub flat: bool,
    pub data_table: bool,
    pub has_no_title: bool,
    pub legend: LegendPlace,
    /// Values at the columns and points, or percentages of a pie.
    pub labels: Option<bool>,
    /// The first category is on the right. Without it, the sheet decides.
    pub from_right: Option<bool>,
    /// The axis with the categories.
    pub across: AxisLook,
    /// The axis with the values.
    pub up: AxisLook,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub has_no_grid: bool,
    /// The format of the numbers. Without it, they look as in the cells.
    pub format: Option<String>,
}

/// Earlier versions wrote this for numbers without a format of their own.
const OWN_FORMAT: &str = "#,##0.##";

pub(crate) fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

/// The setting `val` of a child. `None` without the child.
fn flag(node: Node<'_, '_>, name: &str) -> Option<bool> {
    let value = child(node, name)?.attribute("val");
    Some(!matches!(value, Some("0" | "false")))
}

fn number(node: Node<'_, '_>, name: &str) -> Option<f64> {
    let number = child(node, name)?.attribute("val")?.trim().parse::<f64>();
    number.ok().filter(|n| n.is_finite())
}

/// The part of the file that says what is in the chart.
pub(crate) fn chart_node<'a, 'i>(doc: &'a Document<'i>) -> Option<Node<'a, 'i>> {
    child(doc.root_element(), "chart")
}

/// The groups of series: one for each kind of chart that is drawn.
pub(crate) fn groups<'a, 'i>(plot: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    plot.children()
        .filter(|n| n.is_element() && n.tag_name().name().ends_with("Chart"))
}

/// The first axis with categories.
pub(crate) fn across<'a, 'i>(plot: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    plot.children()
        .find(|n| n.is_element() && matches!(n.tag_name().name(), "catAx" | "dateAx"))
}

/// The text of a title, typed or taken from a cell.
pub(crate) fn title_text(title: Node<'_, '_>) -> Option<String> {
    let text = child(title, "tx")?;
    let name = if child(text, "rich").is_some() {
        "t"
    } else {
        "v"
    };
    let mut out = String::new();
    for (at, paragraph) in text
        .descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "p" | "strCache"))
        .enumerate()
    {
        if at > 0 {
            out.push(' ');
        }
        let parts = paragraph
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == name);
        out.extend(parts.filter_map(|n| n.text()));
    }
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_owned())
}

/// The title of the chart itself, and how the rest looks.
pub(crate) fn read(doc: &Document<'_>, series: &[Option<String>]) -> (Option<String>, ChartLook) {
    let mut look = ChartLook {
        has_no_title: true,
        legend: LegendPlace::Hidden,
        labels: Some(false),
        ..ChartLook::default()
    };
    let Some(chart) = chart_node(doc) else {
        return (None, look);
    };
    let title = child(chart, "title");
    let mut text = title.and_then(title_text);
    // Without a text, the name of a single series is the title.
    let is_off = title.is_none() && flag(chart, "autoTitleDeleted") == Some(true);
    let has_name = !is_off && matches!(series, [_]);
    if let (None, false, [name]) = (&text, is_off, series) {
        text.clone_from(name);
    }
    // The file may name the cell of the title without its text.
    look.has_no_title = text.is_none() && !has_name;
    if let Some(legend) = child(chart, "legend") {
        let place = child(legend, "legendPos").and_then(|n| n.attribute("val"));
        look.legend = match place {
            Some("t") => LegendPlace::Top,
            Some("b") => LegendPlace::Bottom,
            Some("l") => LegendPlace::Left,
            _ => LegendPlace::Right,
        };
    }
    let Some(plot) = child(chart, "plotArea") else {
        return (text, look);
    };
    let shows_labels = |of: Node<'_, '_>| {
        child(of, "dLbls").is_some_and(|labels| {
            flag(labels, "delete") != Some(true)
                && ["showVal", "showPercent"]
                    .iter()
                    .any(|name| flag(labels, name) == Some(true))
        })
    };
    look.labels = Some(groups(plot).any(|group| {
        let series = group.children().filter(|n| n.tag_name().name() == "ser");
        shows_labels(group) || series.into_iter().any(shows_labels)
    }));
    let axis = |node: Node<'_, '_>| AxisLook {
        is_hidden: flag(node, "delete") == Some(true),
        title: child(node, "title").and_then(title_text),
    };
    if let Some(node) = across(plot) {
        look.across = axis(node);
        let direction = child(node, "scaling").and_then(|n| child(n, "orientation"));
        let direction = direction.and_then(|n| n.attribute("val"));
        look.from_right = Some(direction == Some("maxMin"));
    }
    if let Some(node) = child(plot, "valAx") {
        look.up = axis(node);
        if let Some(scaling) = child(node, "scaling") {
            look.min = number(scaling, "min");
            look.max = number(scaling, "max");
        }
        look.step = number(node, "majorUnit").filter(|step| *step > 0.);
        look.has_no_grid = child(node, "majorGridlines").is_none();
        let format = child(node, "numFmt")
            .filter(|n| !matches!(n.attribute("sourceLinked"), Some("1" | "true")));
        look.format = format
            .and_then(|n| n.attribute("formatCode"))
            .filter(|code| !code.is_empty() && *code != OWN_FORMAT)
            .map(str::to_owned);
    }
    (text, look)
}

/// The color of a `srgbClr` or `schemeClr`, whose lightness may be changed.
pub(crate) fn color(node: Node<'_, '_>, theme: &[Color]) -> Option<Color> {
    let value = node.attribute("val")?;
    if node.tag_name().name() == "srgbClr" {
        return Color::from_hex(value);
    }
    let at = match value {
        "bg1" | "lt1" => 0,
        "tx1" | "dk1" => 1,
        "bg2" | "lt2" => 2,
        "tx2" | "dk2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    };
    let part = |name| number(node, name).map(|n| n / 100_000.);
    let color = *theme.get(at)?;
    let tint = match (part("lumOff"), part("lumMod")) {
        (Some(lighter), _) if lighter > 0. => lighter.min(1.),
        (_, Some(rest)) => (rest - 1.).clamp(-1., 0.),
        _ => return Some(color),
    };
    Some(color.with_tint(tint))
}

/// The colors of the series, in their order, or of the slices of a pie, by their number.
pub(crate) fn colors(doc: &Document<'_>, kind: ChartKind, theme: &[Color]) -> Vec<Option<Color>> {
    let mut colors = Vec::new();
    let pie = kind == ChartKind::Pie;
    let name = if pie {
        "dPt"
    } else if kind.modern() {
        "series"
    } else {
        "ser"
    };
    let nodes = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == name);
    for (at, node) in nodes.enumerate() {
        let id = child(node, "idx").and_then(|n| n.attribute("val"));
        let id = match pie {
            true => id.and_then(|s| s.parse::<usize>().ok()),
            false => Some(at),
        };
        let Some(id) = id.filter(|&id| id < 4096) else {
            continue;
        };
        let look = child(node, "spPr");
        let found = look.and_then(|n| {
            n.descendants()
                .filter(|n| matches!(n.tag_name().name(), "srgbClr" | "schemeClr"))
                .find_map(|n| color(n, theme))
        });
        if let Some(color) = found {
            if id >= colors.len() {
                colors.resize(id + 1, None);
            }
            colors[id] = Some(color);
        }
    }
    colors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(inner: &str, names: &[Option<String>]) -> (Option<String>, ChartLook) {
        let xml = format!(
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><c:chart>{inner}</c:chart></c:chartSpace>"#
        );
        read(&Document::parse(&xml).unwrap(), names)
    }

    #[test]
    fn the_title_of_an_axis_is_not_that_of_the_chart() {
        let axis = r#"<c:plotArea><c:valAx><c:title><c:tx><c:rich><a:p><a:r><a:t>Tons</a:t></a:r></a:p></c:rich></c:tx></c:title></c:valAx></c:plotArea>"#;
        let two = [Some("A".to_owned()), Some("B".to_owned())];
        let (title, found) = look(axis, &two);
        assert_eq!(title, None);
        assert!(found.has_no_title);
        assert_eq!(found.up.title.as_deref(), Some("Tons"));
        // A single series gives its name, unless somebody deleted the title.
        assert_eq!(look(axis, &two[..1]).0.as_deref(), Some("A"));
        let deleted = format!(r#"<c:autoTitleDeleted val="1"/>{axis}"#);
        let (title, found) = look(&deleted, &two[..1]);
        assert!(title.is_none() && found.has_no_title);
        // Its name can be in a cell, without a copy of it in the file.
        let (title, found) = look(axis, &[None]);
        assert!(title.is_none() && !found.has_no_title);
    }

    #[test]
    fn colors_of_the_theme_get_lighter_and_darker() {
        let xml = r#"<x xmlns:a="a"><a:schemeClr val="accent1"/><a:schemeClr val="accent1"><a:lumMod val="75000"/></a:schemeClr><a:schemeClr val="accent1"><a:lumMod val="60000"/><a:lumOff val="40000"/></a:schemeClr><a:schemeClr val="phClr"/></x>"#;
        let doc = Document::parse(xml).unwrap();
        let theme = crate::model::default_theme_colors();
        let found: Vec<_> = doc
            .root_element()
            .children()
            .map(|n| color(n, &theme))
            .collect();
        assert_eq!(found[0], Some(theme[4]));
        assert_eq!(found[1], Some(theme[4].with_tint(-0.25)));
        assert_eq!(found[2], Some(theme[4].with_tint(0.4)));
        assert_eq!(found[3], None);
    }
}
