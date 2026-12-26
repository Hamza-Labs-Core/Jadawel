// SPDX-License-Identifier: MPL-2.0
//! Read the formatting rules of a sheet. A rule that says something unknown is kept as
//! such: it draws nothing, and neither do the rules after it where it applies.
use roxmltree::{Document, Node};

use super::*;
use crate::keep::{child, elements, is_on, read_areas};
use crate::parser::xlsx::{parse_color_node, read_dxf};
use crate::security::SecurityLimits;

/// More rules than this are not looked at.
const MAX_RULES: usize = 20_000;

fn named<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    elements(node).filter(move |n| n.tag_name().name() == name)
}

/// An attribute that is on if it is missing.
fn unless_off(node: Node<'_, '_>, name: &str) -> bool {
    node.attribute(name).is_none_or(|value| is_on(Some(value)))
}

fn text<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.text().map(str::trim).filter(|text| !text.is_empty())
}

pub(super) fn read(wb: &Workbook, index: usize) -> Vec<Rule> {
    let Some(xml) = crate::keep::sheet_with_rules(wb, index) else {
        return Vec::new();
    };
    let Ok(doc) = Document::parse(&xml) else {
        return Vec::new();
    };
    let root = doc.root_element();
    let mut rules: Vec<(Option<&str>, Rule)> = Vec::new();
    for block in named(root, "conditionalFormatting") {
        let Some(areas) = block.attribute("sqref").and_then(read_areas) else {
            continue;
        };
        let areas: Arc<[MergedRange]> = areas.into();
        for node in named(block, "cfRule") {
            let id = node.descendants().find(|n| n.tag_name().name() == "id");
            rules.push((id.and_then(text), rule(wb, node, &areas)));
        }
    }
    let list = child(root, "extLst").into_iter().flat_map(elements);
    let blocks = list
        .flat_map(|ext| ext.descendants())
        .filter(|n| n.tag_name().name() == "conditionalFormatting");
    for block in blocks {
        let areas = child(block, "sqref").and_then(text).and_then(read_areas);
        let areas: Option<Arc<[MergedRange]>> = areas.map(Into::into);
        for node in named(block, "cfRule") {
            let id = node.attribute("id");
            // The rest of a rule that is also there in the older form.
            let old = rules.iter_mut().find(|(old, _)| id.is_some() && *old == id);
            if let Some((_, old)) = old {
                if let Some(bar) = child(node, "dataBar") {
                    old.test = data_bar(wb, bar, Some(&old.test));
                } else if matches!(node.attribute("type"), Some("iconSet" | "colorScale")) {
                    if let Some(extended) = test(wb, node, &[]) {
                        old.test = extended;
                    }
                }
            } else if let Some(areas) = &areas {
                rules.push((None, rule(wb, node, areas)));
            }
        }
    }
    if rules.len() > MAX_RULES {
        return Vec::new();
    }
    let mut rules: Vec<Rule> = rules.into_iter().map(|(_, rule)| rule).collect();
    rules.sort_by_key(|rule| rule.priority);
    rules
}

fn rule(wb: &Workbook, node: Node<'_, '_>, areas: &Arc<[MergedRange]>) -> Rule {
    let format = match child(node, "dxf") {
        Some(dxf) => read_dxf(
            dxf,
            &wb.theme_colors,
            &wb.indexed_colors,
            &mut 0,
            &SecurityLimits::default(),
        )
        .ok()
        .map(|(_, format)| format),
        None => {
            let id = node.attribute("dxfId").and_then(|id| id.parse().ok());
            id.and_then(|id: usize| wb.dxf_styles.get(id).cloned())
        }
    };
    let priority = node.attribute("priority").and_then(|p| p.parse().ok());
    let formulas: Vec<&str> = elements(node)
        .filter(|n| matches!(n.tag_name().name(), "formula" | "f"))
        .filter_map(text)
        .collect();
    Rule {
        test: test(wb, node, &formulas).unwrap_or(Test::Unknown),
        areas: Arc::clone(areas),
        anchor: crate::keep::anchor(areas),
        priority: priority.unwrap_or(i64::MAX),
        stop: is_on(node.attribute("stopIfTrue")),
        format: format.unwrap_or_default(),
    }
}

fn test(wb: &Workbook, node: Node<'_, '_>, formulas: &[&str]) -> Option<Test> {
    use BinaryOp::*;
    let first = || formulas.first().map(|f| Operand::read(f));
    Some(match node.attribute("type")? {
        // The texts, blanks, errors and dates come with a formula that says the same.
        "expression" | "containsText" | "notContainsText" | "beginsWith" | "endsWith"
        | "containsBlanks" | "notContainsBlanks" | "containsErrors" | "notContainsErrors"
        | "timePeriod" => Test::Formula(first()?),
        "cellIs" => {
            let op = match node.attribute("operator")? {
                "equal" => Eq,
                "notEqual" => Neq,
                "lessThan" => Lt,
                "lessThanOrEqual" => Lte,
                "greaterThan" => Gt,
                "greaterThanOrEqual" => Gte,
                between @ ("between" | "notBetween") => {
                    let second = Operand::read(formulas.get(1)?);
                    return Some(Test::Between(between == "between", first()?, second));
                }
                _ => return None,
            };
            Test::Compare(op, first()?)
        }
        "top10" => Test::Top {
            rank: node.attribute("rank")?.parse().ok()?,
            is_percent: is_on(node.attribute("percent")),
            is_bottom: is_on(node.attribute("bottom")),
        },
        "aboveAverage" => Test::Average {
            is_above: unless_off(node, "aboveAverage"),
            or_equal: is_on(node.attribute("equalAverage")),
            deviations: node.attribute("stdDev").map_or(Ok(0), str::parse).ok()?,
        },
        "duplicateValues" => Test::Same(true),
        "uniqueValues" => Test::Same(false),
        "colorScale" => {
            let node = child(node, "colorScale")?;
            let points: Option<Vec<Point>> = named(node, "cfvo").map(point).collect();
            let colors: Option<Vec<Color>> = named(node, "color")
                .map(|n| parse_color_node(n, &wb.theme_colors, &wb.indexed_colors))
                .collect();
            let (points, colors) = (points?, colors?);
            if points.len() != colors.len() || !(2..=3).contains(&points.len()) {
                return None;
            }
            Test::Scale(points, colors)
        }
        "dataBar" => data_bar(wb, child(node, "dataBar")?, None),
        "iconSet" => icons(child(node, "iconSet")?)?,
        _ => return None,
    })
}

fn point(node: Node<'_, '_>) -> Option<Point> {
    let value = node
        .attribute("val")
        .map(str::trim)
        .or_else(|| child(node, "f").and_then(text));
    let number = || value?.parse().ok().filter(|v: &f64| v.is_finite());
    let share = || number().filter(|v| (0. ..=100.).contains(v));
    Some(match node.attribute("type")? {
        "min" => Point::Min,
        "max" => Point::Max,
        "autoMin" => Point::AutoMin,
        "autoMax" => Point::AutoMax,
        "percent" => Point::Percent(share()?),
        "percentile" => Point::Percentile(share()?),
        "num" | "formula" => match number() {
            Some(number) => Point::Number(number),
            None => Point::Formula(value?.trim_start_matches('=').to_owned()),
        },
        _ => return None,
    })
}

/// A data bar, in its older or newer form. The newer one leaves out what the older one says.
fn data_bar(wb: &Workbook, node: Node<'_, '_>, old: Option<&Test>) -> Test {
    let is_new = node
        .tag_name()
        .namespace()
        .is_some_and(|ns| ns.contains("schemas.microsoft.com"));
    let old = match old {
        Some(Test::Bar(bar)) => Some(bar),
        Some(_) => return Test::Unknown,
        None => None,
    };
    let color = |name: &str| {
        child(node, name).and_then(|n| parse_color_node(n, &wb.theme_colors, &wb.indexed_colors))
    };
    let length = |name: &str, missing: f64| -> Option<f64> {
        let length = node.attribute(name).map_or(Ok(missing), str::parse).ok()?;
        (0. ..=100.).contains(&length).then_some(length)
    };
    let read = || -> Option<BarRule> {
        let points: Option<Vec<Point>> = named(node, "cfvo").map(point).collect();
        let [low, high] = <[Point; 2]>::try_from(points?).ok()?;
        let color = color("color")
            .or_else(|| color("fillColor"))
            .or(old.map(|old| old.color))?;
        let border = || color_of(node, "borderColor", wb).unwrap_or(color);
        let has_border = is_new && is_on(node.attribute("border"));
        let same = is_on(node.attribute("negativeBarColorSameAsPositive"));
        let negative = color_of(node, "negativeFillColor", wb);
        // Without its own color, the line around a negative bar is that of the others.
        let same_border = unless_off(node, "negativeBarBorderColorSameAsPositive");
        let negative_border = color_of(node, "negativeBorderColor", wb).filter(|_| !same_border);
        Some(BarRule {
            low,
            high,
            lengths: (length("minLength", 10.)?, length("maxLength", 90.)?),
            color,
            negative: match negative {
                _ if same || !is_new => color,
                Some(color) => color,
                None => Color::rgb(255, 0, 0),
            },
            border: has_border.then(border),
            negative_border: has_border.then(|| negative_border.unwrap_or_else(border)),
            fades: unless_off(node, "gradient"),
            hides_value: !unless_off(node, "showValue") || old.is_some_and(|old| old.hides_value),
            axis: match node.attribute("axisPosition") {
                _ if !is_new => Axis::Without,
                None | Some("automatic") => Axis::Automatic,
                Some("none") => Axis::Without,
                Some("middle") => Axis::Middle,
                Some(_) => return None,
            },
            axis_color: color_of(node, "axisColor", wb).unwrap_or(Color::rgb(0, 0, 0)),
            to_left: match node.attribute("direction") {
                None | Some("context") => None,
                Some("leftToRight") => Some(false),
                Some("rightToLeft") => Some(true),
                Some(_) => return None,
            },
        })
    };
    read().map_or(Test::Unknown, |bar| Test::Bar(Box::new(bar)))
}

fn color_of(node: Node<'_, '_>, name: &str, wb: &Workbook) -> Option<Color> {
    parse_color_node(child(node, name)?, &wb.theme_colors, &wb.indexed_colors)
}

fn icons(node: Node<'_, '_>) -> Option<Test> {
    let points: Option<Vec<(Point, bool)>> = named(node, "cfvo")
        .map(|n| Some((point(n)?, unless_off(n, "gte"))))
        .collect();
    let points = points?;
    let set = node.attribute("iconSet").unwrap_or("3TrafficLights1");
    let mut shown: Vec<Option<Icon>> = Vec::new();
    let count = points.len();
    let mut add = |found: Option<(Shape, Color)>| {
        let place = (shown.len() as u8 + 1, count as u8);
        let icon = found.map(|(shape, color)| Icon {
            shape,
            color,
            place,
        });
        shown.push(icon);
    };
    if is_on(node.attribute("custom")) {
        for icon in named(node, "cfIcon") {
            let set = icon.attribute("iconSet")?;
            add(match set {
                "NoIcons" => None,
                _ => Some(icons::icon(set, icon.attribute("iconId")?.parse().ok()?)?),
            });
        }
    } else {
        for index in 0..icons::len(set)? {
            add(icons::icon(set, index));
        }
    }
    if shown.len() != count || !(3..=5).contains(&count) {
        return None;
    }
    if is_on(node.attribute("reverse")) {
        let places: Vec<_> = (1..=count as u8).map(|at| (at, count as u8)).collect();
        shown.reverse();
        for (icon, place) in shown.iter_mut().zip(places) {
            if let Some(icon) = icon {
                icon.place = place;
            }
        }
    }
    Some(Test::Icons {
        points,
        icons: shown,
        hides_value: !unless_off(node, "showValue"),
    })
}
