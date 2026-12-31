// SPDX-License-Identifier: MPL-2.0
//! Formatting rules in the form of the file: read one so that it can be changed, and write
//! it as Excel does. A rule that would lose something on the way is [`RuleTest::Other`].
use roxmltree::{Document, Node};

use super::spec::*;
use super::typed::{date_text, typed, typed_number};
use super::Axis;
use crate::edit::{check_formula_length, shift_formula_relative};
use crate::keep::{child, elements, is_on, raw, tag_name, write_areas, Edits};
use crate::model::{CellError, CellValue, Color, MergedRange, Workbook};
use crate::parser::xlsx::parse_color_node;
use crate::pivot_show::Frame;
use crate::table::DxfStyle;
use crate::table_xml::{escape_xml_attr, escape_xml_text};
use crate::write::{argb_hex, cell_ref_a1, number};
use crate::{JadawelError, Result};

const BLOCK: &str = "conditionalFormatting";
/// The extensions with rules in the newer form, and with the name of the newer half of one.
const NEW_RULES: &str = "{78C0D931-6437-407d-A8EE-F0AAD7539E65}";
const LINK: &str = "{B025F937-C7B1-47D3-B67F-A62EFF666E3E}";
const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";
/// More rules than this are not looked at.
pub(crate) const MAX_RULES: usize = 20_000;
/// The largest number that the format has for the place of a rule.
pub(crate) const MAX_PRIORITY: i64 = i32::MAX as i64;
/// More cells than this are not looked at to see whether rules are for dates.
const MAX_DATE_CELLS: usize = 2_000_000;
/// Excel's limit for a text in a formula.
const MAX_TEXT: usize = 255;

pub(crate) fn refuse(message: &str) -> JadawelError {
    JadawelError::MalformedContent(message.into())
}

fn quoted(text: &str) -> Result<String> {
    if text.encode_utf16().count() > MAX_TEXT {
        return Err(refuse(TEXT_LENGTH_MESSAGE));
    }
    Ok(format!("\"{}\"", text.replace('"', "\"\"")))
}

/// A formula as the file has it, if Excel takes it in a rule.
fn formula(wb: &Workbook, text: &str) -> Result<String> {
    rule_formula(wb, text, false)
}

/// The same. With `is_entry`, the rule says what may be typed. Such a rule can name other
/// sheets, and all cells of a spilled result.
pub(crate) fn rule_formula(wb: &Workbook, text: &str, is_entry: bool) -> Result<String> {
    let text = &*wb.region.typed_formula(text.trim())?;
    if text.is_empty() {
        return Err(refuse(VALUE_MESSAGE));
    }
    check_formula_length(text)?;
    let depth = crate::formula::EvalLimits::default().max_depth;
    if wb.parse_formula(text, depth).is_err() {
        return Err(refuse(FORMULA_MESSAGE));
    }
    // What is left when the texts are out. A name of a sheet in quotes is never one.
    let bare: String = text.split('"').step_by(2).collect();
    const ERRORS: [&str; 7] = [
        "#REF!", "#NULL!", "#DIV/0!", "#NUM!", "#VALUE!", "#NAME?", "#N/A",
    ];
    let bare = (ERRORS.iter()).fold(bare.to_uppercase(), |bare, error| bare.replace(error, ""));
    if bare.contains('!') && !is_entry {
        return Err(refuse(OTHER_SHEET_MESSAGE));
    }
    if bare.contains('[') {
        return Err(refuse(TABLE_NAME_MESSAGE));
    }
    if bare.contains('{') || (bare.contains('#') && !is_entry) {
        return Err(refuse(FORMULA_MESSAGE));
    }
    Ok(crate::formula::excel_names::to_file(text, &wb.own_functions).into_owned())
}

/// A typed value as the file has it.
fn operand(wb: &Workbook, text: &str) -> Result<String> {
    if let Some(text) = text.trim_start().strip_prefix('=') {
        return formula(wb, text);
    }
    if text.trim().is_empty() {
        return Err(refuse(VALUE_MESSAGE));
    }
    if let Some(text) = text.strip_prefix('\'') {
        return quoted(text);
    }
    match typed(wb, text)? {
        CellValue::Number(n) => Ok(number(n)),
        CellValue::Bool(b) => Ok(if b { "TRUE" } else { "FALSE" }.into()),
        CellValue::Error(error) => Ok(error.as_str().into()),
        _ => quoted(text),
    }
}

/// The way back: how somebody would type what the file has. `dates` says that the rule is for
/// dates.
fn shown(wb: &Workbook, formula: &str, dates: bool) -> String {
    let formula = formula.trim().trim_start_matches('=');
    if let Some(n) = formula.parse().ok().filter(|n: &f64| n.is_finite()) {
        let date = if dates { date_text(wb, n) } else { None };
        return date.unwrap_or_else(|| wb.region.signs().of_plain(formula.to_owned()));
    }
    if ["TRUE", "FALSE"].contains(&formula) || CellError::from_code(formula).is_some() {
        return formula.to_owned();
    }
    if let Some(text) = text_in(formula) {
        let is_text = matches!(typed(wb, &text), Ok(CellValue::Text(_)));
        let is_safe = is_text && !text.starts_with(['=', '\'']) && !text.trim().is_empty();
        return if is_safe { text } else { format!("'{text}") };
    }
    format!("={}", wb.typed_formula(formula))
}

/// The text of a formula that is nothing but a text.
fn text_in(formula: &str) -> Option<String> {
    let inner = formula.strip_prefix('"')?.strip_suffix('"')?;
    let is_one = !inner.replace("\"\"", "").contains('"');
    is_one.then(|| inner.replace("\"\"", "\""))
}

/// The formula that says what a rule with a name says, as Excel writes it. `cell` is the
/// first one of the rule.
fn named_formula(test: &RuleTest, cell: &str) -> Result<Option<String>> {
    let c = cell;
    let formula = match test {
        RuleTest::Text(kind, text) => {
            if text.is_empty() {
                return Err(refuse(VALUE_MESSAGE));
            }
            let text = quoted(text)?;
            match kind {
                TextTest::Contains => format!("NOT(ISERROR(SEARCH({text},{c})))"),
                TextTest::NotContains => format!("ISERROR(SEARCH({text},{c}))"),
                TextTest::Begins => format!("LEFT({c},LEN({text}))={text}"),
                TextTest::Ends => format!("RIGHT({c},LEN({text}))={text}"),
            }
        }
        RuleTest::Blank(true) => format!("LEN(TRIM({c}))=0"),
        RuleTest::Blank(false) => format!("LEN(TRIM({c}))>0"),
        RuleTest::Error(true) => format!("ISERROR({c})"),
        RuleTest::Error(false) => format!("NOT(ISERROR({c}))"),
        RuleTest::Date(period) => {
            let month = |step: &str| {
                format!("AND(MONTH({c})=MONTH(EDATE(TODAY(),{step})),YEAR({c})=YEAR(EDATE(TODAY(),{step})))")
            };
            match period {
                Period::Yesterday => format!("FLOOR({c},1)=TODAY()-1"),
                Period::Today => format!("FLOOR({c},1)=TODAY()"),
                Period::Tomorrow => format!("FLOOR({c},1)=TODAY()+1"),
                Period::Last7Days => {
                    format!("AND(TODAY()-FLOOR({c},1)<=6,FLOOR({c},1)<=TODAY())")
                }
                Period::LastWeek => format!("AND(TODAY()-ROUNDDOWN({c},0)>=(WEEKDAY(TODAY())),TODAY()-ROUNDDOWN({c},0)<(WEEKDAY(TODAY())+7))"),
                Period::ThisWeek => format!("AND(TODAY()-ROUNDDOWN({c},0)<=WEEKDAY(TODAY())-1,ROUNDDOWN({c},0)-TODAY()<=7-WEEKDAY(TODAY()))"),
                Period::NextWeek => format!("AND(ROUNDDOWN({c},0)-TODAY()>(7-WEEKDAY(TODAY())),ROUNDDOWN({c},0)-TODAY()<(15-WEEKDAY(TODAY())))"),
                Period::LastMonth => month("0-1"),
                Period::ThisMonth => {
                    format!("AND(MONTH({c})=MONTH(TODAY()),YEAR({c})=YEAR(TODAY()))")
                }
                Period::NextMonth => month("0+1"),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(formula))
}

/// The type of such a rule, and its operator if it has one.
fn type_of(test: &RuleTest) -> (&'static str, Option<&'static str>) {
    match test {
        RuleTest::Text(TextTest::Contains, _) => ("containsText", Some("containsText")),
        RuleTest::Text(TextTest::NotContains, _) => ("notContainsText", Some("notContains")),
        RuleTest::Text(TextTest::Begins, _) => ("beginsWith", Some("beginsWith")),
        RuleTest::Text(TextTest::Ends, _) => ("endsWith", Some("endsWith")),
        RuleTest::Blank(true) => ("containsBlanks", None),
        RuleTest::Blank(false) => ("notContainsBlanks", None),
        RuleTest::Error(true) => ("containsErrors", None),
        RuleTest::Error(false) => ("notContainsErrors", None),
        RuleTest::Date(_) => ("timePeriod", None),
        RuleTest::Same(true) => ("duplicateValues", None),
        RuleTest::Same(false) => ("uniqueValues", None),
        RuleTest::Top { .. } => ("top10", None),
        RuleTest::Average { .. } => ("aboveAverage", None),
        RuleTest::Compare(compare, ..) => ("cellIs", Some(compare.name())),
        RuleTest::Formula(_) | RuleTest::Other => ("expression", None),
        RuleTest::Scale(_) => ("colorScale", None),
        RuleTest::Bar { .. } => ("dataBar", None),
        RuleTest::Icons { .. } => ("iconSet", None),
    }
}

/// The type and the value of a limit in the file.
fn limit(wb: &Workbook, limit: &Limit, is_high: bool) -> Result<(&'static str, Option<String>)> {
    let share = |text: &str| {
        let text = text.trim().trim_end_matches(['%', '٪']);
        let share = typed_number(text, wb.region).filter(|n: &f64| (0. ..=100.).contains(n));
        share
            .map(|n| Some(number(n)))
            .ok_or_else(|| refuse(PERCENT_MESSAGE))
    };
    Ok(match limit {
        Limit::Lowest => ("min", None),
        Limit::Highest => ("max", None),
        Limit::Automatic if is_high => ("autoMax", None),
        Limit::Automatic => ("autoMin", None),
        Limit::Percent(text) => ("percent", share(text)?),
        Limit::Percentile(text) => ("percentile", share(text)?),
        Limit::Number(text) => {
            let value = operand(wb, text)?;
            let is_formula = text.trim_start().starts_with('=');
            if is_formula && shift_formula_relative(&value, 1, 1) != value {
                return Err(refuse(ABSOLUTE_MESSAGE));
            }
            if !is_formula && value.parse::<f64>().is_err() {
                return Err(refuse(NUMBER_MESSAGE));
            }
            (if is_formula { "formula" } else { "num" }, Some(value))
        }
    })
}

/// The two halves of a rule. Visual rules link their standard and extended representations.
struct Written {
    old: String,
    new: Option<String>,
}

/// Write a rule whose formulas are for the cell `first`. `p` is the prefix of the file.
fn write(
    wb: &Workbook,
    spec: &RuleSpec,
    first: (u32, u32),
    format: Option<usize>,
    priority: i64,
    p: &str,
    id: &str,
) -> Result<Written> {
    let (kind, operator) = type_of(&spec.test);
    let mut tag = format!(r#"<{p}cfRule type="{kind}""#);
    let mut inner = String::new();
    let mut new = None;
    let mut attribute = |name: &str, value: &str| {
        tag.push_str(&format!(r#" {name}="{}""#, escape_xml_attr(value)));
    };
    if let Some(format) = format.filter(|_| spec.test.has_format()) {
        attribute("dxfId", &format.to_string());
    }
    attribute("priority", &priority.to_string());
    if spec.stop && spec.test.has_format() {
        attribute("stopIfTrue", "1");
    }
    if let Some(operator) = operator {
        attribute("operator", operator);
    }
    let mut formulas = Vec::new();
    let cfvo = |(kind, value): (&str, Option<String>), equal: bool| {
        let value = value.map(|v| format!(r#" val="{}""#, escape_xml_attr(&v)));
        let gte = if equal { "" } else { r#" gte="0""# };
        format!(
            r#"<{p}cfvo type="{kind}"{}{gte}/>"#,
            value.unwrap_or_default()
        )
    };
    let extended_limit = |(kind, value): (&str, Option<String>), equal: bool| {
        let gte = if equal { "" } else { r#" gte="0""# };
        match value {
            Some(value) => format!(
                r#"<x14:cfvo type="{kind}"{gte}><xm:f>{}</xm:f></x14:cfvo>"#,
                escape_xml_text(&value)
            ),
            None => format!(r#"<x14:cfvo type="{kind}"{gte}/>"#),
        }
    };
    let color_of = |name: &str, color: Color| format!(r#"<{name} rgb="{}"/>"#, argb_hex(color));
    match &spec.test {
        RuleTest::Other => return Err(refuse(OTHER_RULE_MESSAGE)),
        RuleTest::Compare(compare, one, two) => {
            formulas.push(operand(wb, one)?);
            if compare.needs_two() {
                formulas.push(operand(wb, two)?);
                let numbers: Vec<f64> = formulas.iter().filter_map(|f| f.parse().ok()).collect();
                if matches!(numbers[..], [low, high] if low > high) {
                    formulas.reverse();
                }
            }
        }
        RuleTest::Formula(text) => {
            let text = text.trim_start();
            formulas.push(formula(wb, text.strip_prefix('=').unwrap_or(text))?);
        }
        RuleTest::Text(_, text) => attribute("text", text),
        RuleTest::Date(period) => attribute("timePeriod", period.name()),
        RuleTest::Blank(_) | RuleTest::Error(_) | RuleTest::Same(_) => {}
        RuleTest::Top {
            rank,
            is_percent,
            is_bottom,
        } => {
            let (most, message) = match is_percent {
                true => (100, PERCENT_RANK_MESSAGE),
                false => (1000, RANK_MESSAGE),
            };
            if !(1..=most).contains(rank) {
                return Err(refuse(message));
            }
            if *is_percent {
                attribute("percent", "1");
            }
            if *is_bottom {
                attribute("bottom", "1");
            }
            attribute("rank", &rank.to_string());
        }
        RuleTest::Average {
            is_above,
            or_equal,
            deviations,
        } => {
            if !is_above {
                attribute("aboveAverage", "0");
            }
            if *or_equal {
                attribute("equalAverage", "1");
            }
            if *deviations > 0 {
                attribute("stdDev", &deviations.to_string());
            }
        }
        RuleTest::Scale(points) => {
            if !(2..=3).contains(&points.len()) {
                return Err(refuse(VALUE_MESSAGE));
            }
            let mut colors = String::new();
            let mut extended = String::new();
            let mut extended_colors = String::new();
            inner = format!("<{p}colorScale>");
            for (at, (point, color)) in points.iter().enumerate() {
                let end = limit(wb, point, at > 0)?;
                extended.push_str(&extended_limit(end.clone(), true));
                extended_colors.push_str(&color_of("x14:color", *color));
                inner.push_str(&cfvo(end, true));
                colors.push_str(&color_of(&format!("{p}color"), *color));
            }
            inner.push_str(&format!("{colors}</{p}colorScale>"));
            new = Some(format!(
                r#"<x14:cfRule type="colorScale" id="{id}"><x14:colorScale>{extended}{extended_colors}</x14:colorScale></x14:cfRule>"#
            ));
        }
        RuleTest::Bar {
            low,
            high,
            color,
            negative,
            axis,
            fades,
            hides_value,
            is_older,
        } => {
            let ends = [limit(wb, low, false)?, limit(wb, high, true)?];
            let shown = if *hides_value {
                r#" showValue="0""#
            } else {
                ""
            };
            // Programs that do not know the newer half take these.
            let old = ends.clone().map(|(kind, value)| match kind {
                "autoMin" => ("min", None),
                "autoMax" => ("max", None),
                _ => (kind, value),
            });
            let old: String = old.into_iter().map(|end| cfvo(end, true)).collect();
            let main = color_of(&format!("{p}color"), *color);
            let is_automatic = [low, high].contains(&&Limit::Automatic);
            inner = format!("<{p}dataBar{shown}>{old}{main}</{p}dataBar>");
            if !*is_older || !*fades || is_automatic {
                let ends = ends.map(|end| extended_limit(end, true));
                let position = match axis {
                    Axis::Automatic => "automatic",
                    Axis::Middle => "middle",
                    Axis::Without => "none",
                };
                let (style, line, negative_line) = match fades {
                    true if *is_older => ("", String::new(), String::new()),
                    true => (
                        r#" border="1" negativeBarBorderColorSameAsPositive="0""#,
                        color_of("x14:borderColor", *color),
                        color_of("x14:negativeBorderColor", *negative),
                    ),
                    false => (r#" gradient="0""#, String::new(), String::new()),
                };
                let lengths = match is_older {
                    true => r#"minLength="10" maxLength="90""#,
                    false => r#"minLength="0" maxLength="100""#,
                };
                new = Some(format!(
                    r#"<x14:cfRule type="dataBar" id="{id}"><x14:dataBar {lengths} axisPosition="{position}"{style}{shown}>{}{line}{}{negative_line}{}</x14:dataBar></x14:cfRule>"#,
                    ends.concat(),
                    color_of("x14:negativeFillColor", *negative),
                    color_of("x14:axisColor", Color::rgb(0, 0, 0)),
                ));
            }
        }
        RuleTest::Icons {
            set,
            limits,
            is_reversed,
            hides_value,
        } => {
            if !super::SETS.contains(&&**set) || limits.len() + 1 != super::set_icons(set).len() {
                return Err(refuse(VALUE_MESSAGE));
            }
            let shown = if *hides_value {
                r#" showValue="0""#
            } else {
                ""
            };
            let reverse = if *is_reversed { r#" reverse="1""# } else { "" };
            let fallback = match set.as_str() {
                "3Stars" => "3TrafficLights1",
                "3Triangles" => "3Arrows",
                "5Boxes" => "5Rating",
                name => name,
            };
            inner = format!(r#"<{p}iconSet iconSet="{fallback}"{shown}{reverse}>"#);
            let mut extended = extended_limit(("percent", Some("0".into())), true);
            inner.push_str(&cfvo(("percent", Some("0".into())), true));
            for (point, equal) in limits {
                if matches!(point, Limit::Automatic | Limit::Lowest | Limit::Highest) {
                    return Err(refuse(NUMBER_MESSAGE));
                }
                let end = limit(wb, point, true)?;
                extended.push_str(&extended_limit(end.clone(), *equal));
                inner.push_str(&cfvo(end, *equal));
            }
            inner.push_str(&format!("</{p}iconSet>"));
            new = Some(format!(
                r#"<x14:cfRule type="iconSet" id="{id}"><x14:iconSet iconSet="{set}"{shown}{reverse}>{extended}</x14:iconSet></x14:cfRule>"#
            ));
        }
    }
    formulas.extend(named_formula(&spec.test, &cell_ref_a1(first.0, first.1))?);
    for formula in formulas {
        inner.push_str(&format!(
            "<{p}formula>{}</{p}formula>",
            escape_xml_text(&formula)
        ));
    }
    if new.is_some() {
        inner.push_str(&format!(r#"<{p}extLst><{p}ext xmlns:x14="{X14}" uri="{LINK}"><x14:id>{id}</x14:id></{p}ext></{p}extLst>"#));
    }
    let old = match inner.is_empty() {
        true => format!("{tag}/>"),
        false => format!("{tag}>{inner}</{p}cfRule>"),
    };
    Ok(Written { old, new })
}

/// A rule in the file.
struct Entry<'a, 'i> {
    node: Node<'a, 'i>,
    /// The newer half of a rule in the older form.
    linked: Option<Node<'a, 'i>>,
    /// It is only there in the newer form.
    is_new: bool,
}

impl Entry<'_, '_> {
    fn priority(&self) -> i64 {
        let priority = self.node.attribute("priority");
        priority
            .and_then(|p| p.trim().parse().ok())
            .unwrap_or(i64::MAX)
    }

    fn is_pivot(&self) -> bool {
        let block = self.node.parent_element();
        block.is_some_and(|block| is_on(block.attribute("pivot")))
    }
}

fn text(node: Node<'_, '_>) -> Option<String> {
    let text: String = node.children().filter_map(|n| n.text()).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn is_rule(node: &Node<'_, '_>) -> bool {
    node.tag_name().name() == "cfRule"
}

fn entries<'a, 'i>(root: Node<'a, 'i>) -> Vec<Entry<'a, 'i>> {
    let list = child(root, "extLst")
        .into_iter()
        .flat_map(|n| n.descendants());
    let mut newer: Vec<Node<'a, 'i>> = list.filter(is_rule).collect();
    let blocks = elements(root).filter(|n| n.tag_name().name() == BLOCK);
    let mut all: Vec<Entry<'a, 'i>> = Vec::new();
    for node in blocks.flat_map(elements).filter(is_rule) {
        let id = node.descendants().find(|n| n.tag_name().name() == "id");
        let id = id.and_then(text);
        let is_half = |n: &Node<'_, '_>| id.is_some() && n.attribute("id") == id.as_deref();
        let linked = newer.iter().position(is_half).map(|at| newer.remove(at));
        all.push(Entry {
            node,
            linked,
            is_new: false,
        });
    }
    all.extend(newer.into_iter().map(|node| Entry {
        node,
        linked: None,
        is_new: true,
    }));
    all
}

fn areas_of(node: Node<'_, '_>) -> Vec<MergedRange> {
    let Some(block) = node.parent_element() else {
        return Vec::new();
    };
    let areas = match child(block, "sqref") {
        Some(list) => text(list),
        None => block.attribute("sqref").map(str::to_owned),
    };
    let areas = areas.as_deref().and_then(crate::keep::read_areas);
    areas.unwrap_or_default()
}

/// A limit as it would be typed.
fn read_limit(wb: &Workbook, node: Node<'_, '_>, dates: bool) -> Option<Limit> {
    let value = node.attribute("val").map(str::to_owned);
    let value = value.or_else(|| child(node, "f").and_then(text));
    let share = || {
        let value = value.clone()?;
        let is_share = value
            .trim()
            .parse()
            .is_ok_and(|n: f64| (0. ..=100.).contains(&n));
        is_share.then(|| wb.region.signs().of_plain(value.trim().to_owned()))
    };
    Some(match node.attribute("type")? {
        "min" => Limit::Lowest,
        "max" => Limit::Highest,
        "autoMin" | "autoMax" => Limit::Automatic,
        "percent" => Limit::Percent(share()?),
        "percentile" => Limit::Percentile(share()?),
        "num" => Limit::Number(shown(wb, value.as_deref()?, dates)),
        "formula" => Limit::Number(format!(
            "={}",
            wb.typed_formula(value.as_deref()?.trim_start_matches('='))
        )),
        _ => return None,
    })
}

fn named<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    elements(node).filter(move |n| n.tag_name().name() == name)
}

/// What a rule looks for. `None` if it says more than can be written again.
fn read_test(
    wb: &Workbook,
    entry: &Entry<'_, '_>,
    first: Option<(u32, u32)>,
    dates: bool,
) -> Option<RuleTest> {
    let node = entry.node;
    if entry.is_new {
        return None;
    }
    let is_off = |node: Node<'_, '_>, name: &str| {
        node.attribute(name)
            .is_some_and(|value| !is_on(Some(value)))
    };
    let color = |node| parse_color_node(node, &wb.theme_colors, &wb.indexed_colors);
    let formulas: Vec<String> = named(node, "formula").filter_map(text).collect();
    let mut tests = Vec::new();
    match node.attribute("type")? {
        "cellIs" => {
            let name = node.attribute("operator")?;
            let compare = Compare::ALL.into_iter().find(|c| c.name() == name)?;
            let mut values = formulas.iter().map(|f| shown(wb, f, dates));
            let one = values.next()?;
            let two = match compare.needs_two() {
                true => values.next()?,
                false => String::new(),
            };
            return Some(RuleTest::Compare(compare, one, two));
        }
        "expression" => {
            let formula = formulas.first()?.trim_start_matches('=');
            return Some(RuleTest::Formula(format!("={}", wb.typed_formula(formula))));
        }
        "top10" => {
            return Some(RuleTest::Top {
                rank: node.attribute("rank")?.parse().ok()?,
                is_percent: is_on(node.attribute("percent")),
                is_bottom: is_on(node.attribute("bottom")),
            })
        }
        "aboveAverage" => {
            return Some(RuleTest::Average {
                is_above: !is_off(node, "aboveAverage"),
                or_equal: is_on(node.attribute("equalAverage")),
                deviations: node.attribute("stdDev").map_or(Ok(0), str::parse).ok()?,
            })
        }
        "duplicateValues" => return Some(RuleTest::Same(true)),
        "uniqueValues" => return Some(RuleTest::Same(false)),
        "colorScale" => {
            let node = child(entry.linked.unwrap_or(node), "colorScale")?;
            let limits: Option<Vec<Limit>> = named(node, "cfvo")
                .map(|n| read_limit(wb, n, dates))
                .collect();
            let colors: Option<Vec<Color>> = named(node, "color").map(color).collect();
            let (limits, colors) = (limits?, colors?);
            let is_whole = limits.len() == colors.len() && (2..=3).contains(&limits.len());
            return is_whole.then(|| RuleTest::Scale(limits.into_iter().zip(colors).collect()));
        }
        "dataBar" => return read_bar(wb, entry, dates),
        "iconSet" => {
            let node = child(entry.linked.unwrap_or(node), "iconSet")?;
            let set = node.attribute("iconSet").unwrap_or("3TrafficLights1");
            let limits = named(node, "cfvo").skip(1);
            let limits: Option<Vec<(Limit, bool)>> = limits
                .map(|n| Some((read_limit(wb, n, dates)?, !is_off(n, "gte"))))
                .collect();
            let limits = limits?;
            let is_whole = limits.len() + 1 == super::set_icons(set).len();
            let is_plain = super::SETS.contains(&set) && !is_on(node.attribute("custom"));
            return (is_whole && is_plain).then(|| RuleTest::Icons {
                set: set.to_owned(),
                limits,
                is_reversed: is_on(node.attribute("reverse")),
                hides_value: is_off(node, "showValue"),
            });
        }
        // The rest is a name for a formula. Other programs may write another one, which
        // then says what is really meant.
        "containsText" | "notContainsText" | "beginsWith" | "endsWith" => {
            let text = node.attribute("text")?;
            tests.extend(TextTest::ALL.map(|kind| RuleTest::Text(kind, text.to_owned())));
        }
        "timePeriod" => {
            let name = node.attribute("timePeriod")?;
            let period = Period::ALL.into_iter().find(|p| p.name() == name)?;
            tests.push(RuleTest::Date(period));
        }
        _ => tests.extend(
            [true, false]
                .into_iter()
                .flat_map(|is_so| [RuleTest::Blank(is_so), RuleTest::Error(is_so)]),
        ),
    }
    let kind = node.attribute("type")?;
    let test = tests.into_iter().find(|test| type_of(test).0 == kind)?;
    let (row, col) = first?;
    let expected = named_formula(&test, &cell_ref_a1(row, col)).ok()??;
    formulas
        .first()?
        .eq_ignore_ascii_case(&expected)
        .then_some(test)
}

fn read_bar(wb: &Workbook, entry: &Entry<'_, '_>, dates: bool) -> Option<RuleTest> {
    let node = child(entry.node, "dataBar")?;
    let color = |node: Node<'_, '_>, name: &str| {
        parse_color_node(child(node, name)?, &wb.theme_colors, &wb.indexed_colors)
    };
    let main = color(node, "color")?;
    let mut fades = true;
    let mut ends = node;
    let mut is_older = true;
    let mut negative = main;
    let mut axis = Axis::Without;
    if let Some(half) = entry.linked {
        ends = child(half, "dataBar")?;
        fades = ends.attribute("gradient").is_none_or(|v| is_on(Some(v)));
        let has = |name: &str, usual: &[Option<&str>]| usual.contains(&ends.attribute(name));
        let is_or_none = |name: &str, usual: Color| color(ends, name).is_none_or(|c| c == usual);
        negative = color(ends, "negativeFillColor").unwrap_or(Color::rgb(255, 0, 0));
        axis = match ends.attribute("axisPosition") {
            None | Some("automatic") => Axis::Automatic,
            Some("none") => Axis::Without,
            Some("middle") => Axis::Middle,
            _ => return None,
        };
        let has_line = is_on(ends.attribute("border"));
        is_older = has("minLength", &[Some("10")])
            && has("maxLength", &[Some("90")])
            && has("axisPosition", &[Some("none")])
            && !has_line;
        let is_newer =
            has("minLength", &[Some("0")]) && has("maxLength", &[Some("100")]) && has_line == fades;
        let is_usual = (is_older || is_newer)
            && has("direction", &[None, Some("context")])
            && !is_on(ends.attribute("negativeBarColorSameAsPositive"))
            && is_or_none("fillColor", main)
            && is_or_none("borderColor", main)
            && is_or_none("negativeBorderColor", negative)
            && is_or_none("axisColor", Color::rgb(0, 0, 0));
        if !is_usual {
            return None;
        }
    } else if node.has_attribute("minLength") || node.has_attribute("maxLength") {
        return None;
    }
    let limits: Option<Vec<Limit>> = named(ends, "cfvo")
        .map(|n| read_limit(wb, n, dates))
        .collect();
    let [low, high] = <[Limit; 2]>::try_from(limits?).ok()?;
    let hides = |node: Node<'_, '_>| {
        let shown = node.attribute("showValue");
        shown.is_some_and(|value| !is_on(Some(value)))
    };
    Some(RuleTest::Bar {
        low,
        high,
        color: main,
        negative,
        axis,
        fades,
        hides_value: hides(node) || hides(ends),
        is_older,
    })
}

/// Whether a rule says a number itself, which can be a date.
fn has_own_number(node: Node<'_, '_>) -> bool {
    let is_number = |text: Option<&str>| text.is_some_and(|t| t.trim().parse::<f64>().is_ok());
    node.descendants().any(|node| match node.tag_name().name() {
        "formula" | "f" => is_number(node.text()),
        "cfvo" => is_number(node.attribute("val")),
        _ => false,
    })
}

/// Whether these cells have numbers, and all of them are dates. `left` is how many cells may
/// still be looked at. After that a date is shown as its number, which is right too.
fn has_dates(wb: &Workbook, sheet: usize, areas: &[MergedRange], left: &mut usize) -> bool {
    let Some(sheet) = wb.sheets.get(sheet) else {
        return false;
    };
    let mut has_date = false;
    for area in areas {
        let rows = (area.start_row, 0)..=(area.end_row, u32::MAX);
        for (&(_, col), cell) in sheet.cells.scan_range(rows) {
            if *left == 0 {
                return false;
            }
            *left -= 1;
            let is_in = (area.start_col..=area.end_col).contains(&col);
            if !is_in || !matches!(cell.value, CellValue::Number(_)) {
                continue;
            }
            let code = wb.format_code_for(cell.style_id);
            if !code.is_some_and(crate::numfmt::is_calendar_date) {
                return false;
            }
            has_date = true;
        }
    }
    has_date
}

fn info(
    wb: &Workbook,
    sheet: usize,
    id: usize,
    entry: &Entry<'_, '_>,
    left: &mut usize,
) -> RuleInfo {
    let node = entry.node;
    let areas = areas_of(node);
    let anchor = crate::keep::anchor(&areas);
    let dates = has_own_number(node) && has_dates(wb, sheet, &areas, left);
    let format = node.attribute("dxfId").and_then(|id| id.parse().ok());
    let known = format.map_or(Some(DxfStyle::default()), |id: usize| {
        wb.dxf_styles.get(id).cloned()
    });
    let is_relative = |node: Node<'_, '_>| {
        let mut formulas = named(node, "formula").filter_map(text);
        formulas.any(|f| !shift_formula_relative(&f, 1, 1).eq_ignore_ascii_case(&f))
    };
    let is_known = known.as_ref().is_some_and(|format| !format.has_other_fill)
        && !areas.is_empty()
        && (anchor.is_some() || !is_relative(node));
    let test = read_test(wb, entry, anchor, dates).filter(|_| is_known);
    RuleInfo {
        id,
        spec: RuleSpec {
            test: test.unwrap_or(RuleTest::Other),
            format: known.unwrap_or_default(),
            stop: is_on(node.attribute("stopIfTrue")),
        },
        areas,
        anchor,
        is_pivot: entry.is_pivot(),
    }
}

/// The rules of a sheet, in the order in which they are looked at. Their numbers hold until
/// one of them changes.
pub fn sheet_rules(wb: &Workbook, index: usize) -> Vec<RuleInfo> {
    let Some(xml) = crate::keep::sheet_with_rules(wb, index) else {
        return Vec::new();
    };
    let all = with_priorities(wb, index, &xml, MAX_DATE_CELLS);
    all.into_iter().map(|(_, info)| info).collect()
}

/// The rules in the XML of a sheet, each after its priority. Dates are numbers in them, so
/// that a rule says the same wherever it is.
pub(crate) fn rules_of(wb: &Workbook, index: usize, xml: &str) -> Vec<(i64, RuleInfo)> {
    with_priorities(wb, index, xml, 0)
}

/// `left` is how many cells may be looked at to find dates.
fn with_priorities(
    wb: &Workbook,
    index: usize,
    xml: &str,
    mut left: usize,
) -> Vec<(i64, RuleInfo)> {
    let Ok(doc) = Document::parse(xml) else {
        return Vec::new();
    };
    let entries = entries(doc.root_element());
    if entries.len() > MAX_RULES {
        return Vec::new();
    }
    let mut all: Vec<(i64, RuleInfo)> = (entries.iter().enumerate())
        .map(|(id, entry)| (entry.priority(), info(wb, index, id, entry, &mut left)))
        .collect();
    all.sort_by_key(|(priority, _)| *priority);
    all
}

/// A rule to add. Its formulas are written for the cell `first`.
pub(crate) struct NewRule<'a> {
    pub spec: &'a RuleSpec,
    pub areas: &'a [MergedRange],
    pub first: (u32, u32),
    pub format: Option<usize>,
    pub priority: i64,
}

/// Whether a rule with formulas for the cell `first` can be written.
pub(crate) fn can_write(wb: &Workbook, spec: &RuleSpec, first: (u32, u32)) -> bool {
    write(wb, spec, first, None, 1, "", "").is_ok()
}

/// A rule as the text has it.
pub(crate) struct InText {
    /// All that it says, except for its place and its number. Its formulas are as they would
    /// be for the cell that was asked for.
    pub look: String,
    /// Whether it looks at other cells.
    pub has_formulas: bool,
    /// Where the blocks with its halves start.
    pub blocks: Vec<usize>,
}

/// The rules in the XML of a sheet, in the order of their ids. Formulas are written as for the
/// cell `at`, so that they can be compared.
pub(crate) fn in_text(xml: &str, at: (u32, u32)) -> Vec<InText> {
    let Ok(doc) = Document::parse(xml) else {
        return Vec::new();
    };
    let is_formula = |text: &str| !text.is_empty() && text.parse::<f64>().is_err();
    let lost = |text: &str| text.matches("#REF!").count();
    let written = |formula: &str, anchor: Option<(u32, u32)>| {
        let formula = formula.trim();
        let moved = anchor
            .filter(|_| is_formula(formula))
            .map(|anchor| crate::keep::relative(formula, anchor, at))
            .filter(|moved| lost(moved) == lost(formula));
        moved.unwrap_or_else(|| formula.to_owned())
    };
    // The text of an element, and whether it has a formula.
    let look = |node: Node<'_, '_>, anchor: Option<(u32, u32)>| {
        let name = node.tag_name().name();
        let mut look = format!("<{name}");
        if name == "id" {
            return (look, false);
        }
        let mut has_formula = false;
        for attribute in node.attributes() {
            let value = match attribute.name() {
                "priority" | "id" | "uid" => continue,
                "val" => {
                    has_formula |= is_formula(attribute.value().trim());
                    written(attribute.value(), anchor)
                }
                _ => attribute.value().to_owned(),
            };
            look.push_str(&format!(" {}={value:?}", attribute.name()));
        }
        let mut inner = text(node).unwrap_or_default();
        if matches!(name, "formula" | "f") {
            has_formula |= is_formula(&inner);
            inner = written(&inner, anchor);
        }
        look.push_str(&format!(">{inner}"));
        (look, has_formula)
    };
    let in_text = |entry: Entry<'_, '_>| {
        let halves: Vec<_> = [Some(entry.node), entry.linked]
            .into_iter()
            .flatten()
            .collect();
        let (mut all, mut has_formulas) = (String::new(), false);
        for half in &halves {
            let anchor = crate::keep::anchor(&areas_of(*half));
            for node in half.descendants().filter(Node::is_element) {
                let (look, has_formula) = look(node, anchor);
                all.push_str(&look);
                has_formulas |= has_formula;
            }
        }
        let blocks = halves.iter().filter_map(|half| half.parent_element());
        InText {
            look: all,
            has_formulas,
            blocks: blocks.map(|block| block.range().start).collect(),
        }
    };
    entries(doc.root_element())
        .into_iter()
        .map(in_text)
        .collect()
}

/// The rules of a sheet on their own, as they are changed.
pub(crate) struct Draft(pub String);

impl Draft {
    /// Change the text with what `edit` finds in it.
    fn change(
        &mut self,
        edit: impl FnOnce(Node<'_, '_>, &mut Edits<'_>) -> Result<()>,
    ) -> Result<()> {
        let doc = Document::parse(&self.0).map_err(|_| refuse(RULE_GONE_MESSAGE))?;
        let mut edits = Edits::new(&self.0);
        edit(doc.root_element(), &mut edits)?;
        let new = edits.finish();
        drop(doc);
        self.0 = new;
        Ok(())
    }

    /// Stretch or shrink the rules of a pivot table, whose results went from the cells `old`
    /// to the cells `new`. Its other rules stay, and so do the rules of other tables. `from`
    /// says which of the old values each new one was.
    pub fn follow_report(
        &mut self,
        old: (MergedRange, Frame),
        new: (MergedRange, Frame),
        from: &[Option<usize>],
    ) -> Result<()> {
        // The same size does not say that the values are in the same places.
        let mut moves = from.iter().enumerate();
        let has_all = from.len() == new.1.cols.group as usize;
        if old == new && has_all && moves.all(|(at, from)| *from == Some(at)) {
            return Ok(());
        }
        let mut has_gone = false;
        self.change(|root, edits| {
            let blocks = root.descendants().filter(|n| {
                n.is_element() && n.tag_name().name() == BLOCK && is_on(n.attribute("pivot"))
            });
            for block in blocks {
                let list = child(block, "sqref");
                let areas = match list {
                    Some(list) => text(list),
                    None => block.attribute("sqref").map(str::to_owned),
                };
                let areas = areas.as_deref().and_then(crate::keep::read_areas);
                let areas = areas.unwrap_or_default();
                let is_inside = |a: &MergedRange| {
                    old.0.contains(a.start_row, a.start_col) && old.0.contains(a.end_row, a.end_col)
                };
                if areas.is_empty() || !areas.iter().all(is_inside) {
                    continue;
                }
                let Some(now) = super::report::follow(&areas, old, new, from) else {
                    continue;
                };
                if now.is_empty() {
                    edits.remove(block);
                    has_gone = true;
                    continue;
                }
                let formulas: Vec<_> = block
                    .descendants()
                    .filter(|n| n.is_element() && matches!(n.tag_name().name(), "formula" | "f"))
                    .filter_map(|n| Some((n, text(n)?)))
                    .collect();
                let ends = (crate::keep::anchor(&areas), crate::keep::anchor(&now));
                let moves = |formula: &str, from, to| {
                    let moved = crate::keep::relative(formula, from, to);
                    (!moved.eq_ignore_ascii_case(formula)).then_some(moved)
                };
                match ends {
                    (Some(from), Some(to)) => {
                        for (node, formula) in &formulas {
                            if let Some(moved) = moves(formula, from, to) {
                                edits.text(*node, &moved);
                            }
                        }
                    }
                    // Nobody knows which cell such formulas are written for.
                    _ if formulas
                        .iter()
                        .any(|(_, f)| moves(f, (0, 0), (1, 1)).is_some()) =>
                    {
                        continue;
                    }
                    _ => {}
                }
                let sqref = write_areas(&now);
                match list {
                    Some(list) => edits.text(list, &sqref),
                    None => edits.attribute(block, "sqref", Some(&sqref)),
                }
            }
            Ok(())
        })?;
        if has_gone {
            self.0 = crate::keep::tidy_rules(std::mem::take(&mut self.0));
        }
        Ok(())
    }

    /// Add a rule for `areas`, whose formulas are written for the cell `first`.
    pub fn add(
        &mut self,
        wb: &Workbook,
        spec: &RuleSpec,
        areas: &[MergedRange],
        first: (u32, u32),
        format: Option<usize>,
        priority: i64,
    ) -> Result<()> {
        self.add_all(
            wb,
            &[NewRule {
                spec,
                areas,
                first,
                format,
                priority,
            }],
        )
    }

    /// Add rules, each with a priority that no other one has.
    pub fn add_all(&mut self, wb: &Workbook, rules: &[NewRule<'_>]) -> Result<()> {
        let ids: Vec<String> = (0..rules.len())
            .map(|at| crate::keep::part_id(&self.0, at))
            .collect();
        self.change(|root, edits| {
            let name = tag_name(&raw(root)[1..]);
            let p = name.strip_suffix("worksheet").unwrap_or_default();
            let (mut old, mut new) = (String::new(), String::new());
            for (rule, id) in rules.iter().zip(&ids) {
                let sqref = write_areas(rule.areas);
                let rule = write(wb, rule.spec, rule.first, rule.format, rule.priority, p, id)?;
                old.push_str(&format!(
                    r#"<{p}{BLOCK} sqref="{sqref}">{}</{p}{BLOCK}>"#,
                    rule.old
                ));
                if let Some(half) = rule.new {
                    new.push_str(&format!(
                        r#"<x14:{BLOCK} xmlns:x14="{X14}" xmlns:xm="{XM}">{half}<xm:sqref>{sqref}</xm:sqref></x14:{BLOCK}>"#
                    ));
                }
            }
            let list = child(root, "extLst");
            if new.is_empty() {
                match list {
                    Some(list) => edits.replace(list.range().start..list.range().start, old),
                    None => edits.append(root, &old),
                }
                return Ok(());
            }
            let mut lists = list.into_iter().flat_map(|n| n.descendants());
            let newer = lists.find(|n| n.tag_name().name() == "conditionalFormattings");
            let ext = format!(
                r#"<{p}ext xmlns:x14="{X14}" uri="{NEW_RULES}"><x14:conditionalFormattings>{new}</x14:conditionalFormattings></{p}ext>"#
            );
            match (list, newer) {
                (Some(list), Some(newer)) => {
                    edits.replace(list.range().start..list.range().start, old);
                    edits.append(newer, &new);
                }
                (Some(list), None) => {
                    edits.replace(list.range().start..list.range().start, old);
                    edits.append(list, &ext);
                }
                _ => edits.append(root, &format!("{old}<{p}extLst>{ext}</{p}extLst>")),
            }
            Ok(())
        })
    }

    /// Take rules out, and give others another priority. The numbers of the rules hold for
    /// both.
    pub fn renew(&mut self, gone: &[usize], priorities: &[(usize, i64)]) -> Result<()> {
        if !priorities.is_empty() || !gone.is_empty() {
            self.change(|root, edits| {
                let all = entries(root);
                let entry = |id: usize| all.get(id).ok_or_else(|| refuse(RULE_GONE_MESSAGE));
                for (id, priority) in priorities {
                    let priority = priority.to_string();
                    edits.attribute(entry(*id)?.node, "priority", Some(&priority));
                }
                for id in gone {
                    let entry = entry(*id)?;
                    edits.remove(entry.node);
                    if let Some(half) = entry.linked {
                        edits.remove(half);
                    }
                }
                Ok(())
            })?;
        }
        if !gone.is_empty() {
            self.0 = crate::keep::tidy_rules(std::mem::take(&mut self.0));
        }
        Ok(())
    }

    /// Make room for a rule with this priority: the ones from there on come after it. Those
    /// of a pivot table cannot, so then it goes behind all of them. Returns the priority
    /// that it can have.
    pub fn make_room(&mut self, mut priority: i64) -> Result<i64> {
        let wanted = priority;
        self.change(|root, edits| {
            let all = entries(root);
            if all.len() >= MAX_RULES {
                return Err(refuse(TOO_MANY_MESSAGE));
            }
            if all.iter().all(|entry| entry.priority() != wanted) {
                return Ok(());
            }
            let numbers = all.iter().map(Entry::priority);
            if all.iter().any(Entry::is_pivot) {
                let last = numbers.filter(|p| *p < MAX_PRIORITY).max();
                priority = last.map_or(1, |last| last + 1);
                return Ok(());
            }
            let after = all.iter().filter(|entry| entry.priority() >= wanted);
            for entry in after.filter(|entry| entry.priority() < MAX_PRIORITY) {
                let next = (entry.priority() + 1).to_string();
                edits.attribute(entry.node, "priority", Some(&next));
            }
            Ok(())
        })?;
        Ok(priority)
    }

    /// Give all rules a number in the order that they have, if some have none that is allowed.
    pub fn number(&mut self) -> Result<()> {
        self.change(|root, edits| {
            let mut all = entries(root);
            all.sort_by_key(Entry::priority);
            let is_damaged = all.iter().any(|entry| entry.priority() > MAX_PRIORITY);
            if is_damaged && !all.iter().any(Entry::is_pivot) {
                for (at, entry) in all.iter().enumerate() {
                    edits.attribute(entry.node, "priority", Some(&(at + 1).to_string()));
                }
            }
            Ok(())
        })
    }

    /// Take rules out. Returns the priority of the last one.
    pub fn remove(&mut self, ids: &[usize]) -> Result<i64> {
        let mut priority = 1;
        self.change(|root, edits| {
            let all = entries(root);
            let numbers = all.iter().map(Entry::priority);
            let last = numbers.filter(|p| *p < MAX_PRIORITY).max().unwrap_or(0);
            for id in ids {
                let entry = all.get(*id).ok_or_else(|| refuse(RULE_GONE_MESSAGE))?;
                // One without a number comes last.
                priority = entry.priority().min(last + 1);
                edits.remove(entry.node);
                if let Some(half) = entry.linked {
                    edits.remove(half);
                }
            }
            Ok(())
        })?;
        self.0 = crate::keep::tidy_rules(std::mem::take(&mut self.0));
        Ok(priority)
    }

    /// Exchange the priorities of two rules without moving intervening rules.
    pub fn swap_priorities(&mut self, id: usize, target: usize) -> Result<()> {
        self.change(|root, edits| {
            let all = entries(root);
            let mut order: Vec<usize> = (0..all.len()).collect();
            order.sort_by_key(|id| all[*id].priority());
            let at = order.iter().position(|other| *other == id);
            let at = at.ok_or_else(|| refuse(RULE_GONE_MESSAGE))?;
            let other = order
                .iter()
                .position(|other| *other == target)
                .ok_or_else(|| refuse(RULE_GONE_MESSAGE))?;
            order.swap(at, other);
            let (one, two) = (&all[order[at]], &all[order[other]]);
            if one.is_pivot() || two.is_pivot() {
                return Err(refuse(PIVOT_MESSAGE));
            }
            let mut set = |entry: &Entry<'_, '_>, priority: i64| {
                edits.attribute(entry.node, "priority", Some(&priority.to_string()));
            };
            let numbers = [one.priority(), two.priority()];
            if numbers[0] != numbers[1] && !numbers.contains(&i64::MAX) {
                set(one, numbers[1]);
                set(two, numbers[0]);
                return Ok(());
            }
            // Some have the same number, or none. Then all of them get new ones.
            if all.iter().any(Entry::is_pivot) {
                return Err(refuse(PIVOT_MESSAGE));
            }
            for (at, id) in order.iter().enumerate() {
                set(&all[*id], at as i64 + 1);
            }
            Ok(())
        })
    }
}

/// Whether the formulas of a rule count from its first cell.
pub(crate) fn depends_on_place(test: &RuleTest) -> bool {
    let is_relative = |typed: &String| {
        let formula = typed.trim_start().strip_prefix('=');
        formula.is_some_and(|f| !shift_formula_relative(f, 1, 1).eq_ignore_ascii_case(f))
    };
    match test {
        RuleTest::Text(..) | RuleTest::Date(_) | RuleTest::Blank(_) | RuleTest::Error(_) => true,
        RuleTest::Compare(_, one, two) => is_relative(one) || is_relative(two),
        RuleTest::Formula(text) => {
            is_relative(&format!("={}", text.trim_start().trim_start_matches('=')))
        }
        _ => false,
    }
}

/// The same rule for another first cell. `None` if a formula would leave the sheet.
pub(crate) fn moved(test: &RuleTest, from: (u32, u32), to: (u32, u32)) -> Option<RuleTest> {
    let moved = |typed: &String| {
        let Some(formula) = typed.trim_start().strip_prefix('=') else {
            return Some(typed.clone());
        };
        let new = crate::keep::relative(formula, from, to);
        let lost = |text: &str| text.matches("#REF!").count();
        (lost(&new) == lost(formula)).then(|| format!("={new}"))
    };
    Some(match test {
        RuleTest::Compare(compare, one, two) => {
            RuleTest::Compare(*compare, moved(one)?, moved(two)?)
        }
        RuleTest::Formula(text) => {
            let text = text.trim_start().trim_start_matches('=');
            RuleTest::Formula(moved(&format!("={text}"))?)
        }
        test => test.clone(),
    })
}
