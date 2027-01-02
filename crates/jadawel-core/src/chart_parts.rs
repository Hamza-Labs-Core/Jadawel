// SPDX-License-Identifier: MPL-2.0
//! DrawingML parts for native spreadsheet charts.
use crate::{
    model::*,
    security::{parse_xml_safe, SecurityLimits},
    JadawelError, Result,
};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::Arc,
};

/// Largest single part that this app opens again.
pub(crate) const MAX_PART_BYTES: usize = 32 * 1024 * 1024;
/// All drawing parts of a workbook, as many as opening keeps.
pub(crate) const MAX_STORED_BYTES: usize = crate::security::MAX_DRAWING_BYTES as usize;
/// More than a new chart takes without its names and values.
const NEW_CHART_BYTES: usize = 16 * 1024;

/// More than a new chart takes without its values, its place in the drawing included.
fn new_chart_bytes(chart: &ChartModel) -> usize {
    let names = chart.series.iter().map(|s| &s.name).chain([&chart.title]);
    // One character may be saved as `&quot;`.
    NEW_CHART_BYTES + names.flatten().map(|name| name.len() * 6).sum::<usize>()
}

pub(crate) const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
pub(crate) const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(crate) const REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart";
pub(crate) const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const X: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";

pub(crate) fn escape(text: &str) -> String {
    text.chars()
        .filter(|&c| c >= ' ' || matches!(c, '\n' | '\t' | '\r'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Reserve every imported path before allocating any new part. Sheet ordinals
/// change on deletion, while relationships in preserved drawings stay intact.
pub(crate) fn reserved(wb: &Workbook) -> std::collections::HashSet<String> {
    let mut used = std::collections::HashSet::new();
    // The opened file may have parts that no sheet here knows about.
    used.extend(wb.source.iter().flat_map(|s| s.part_names()).cloned());
    for sheet in &wb.sheets {
        let related = sheet
            .tables
            .iter()
            .filter_map(|t| t.raw_part.as_ref())
            .flat_map(|p| &p.related_parts)
            .chain(sheet.opaque_tables.iter().flat_map(|p| &p.related_parts));
        let table_paths = sheet
            .tables
            .iter()
            .filter_map(|t| t.raw_part.as_ref()?.part_path.as_ref())
            .chain(
                sheet
                    .opaque_tables
                    .iter()
                    .filter_map(|p| p.part_path.as_ref()),
            );
        for path in sheet
            .chart_paths
            .iter()
            .chain(sheet.drawing_parts.iter().flat_map(|d| d.files.keys()))
            .chain(related.map(|(p, _)| p))
            .chain(table_paths)
        {
            used.insert(path.trim_start_matches('/').to_ascii_lowercase());
        }
    }
    used
}

pub(crate) fn allocate(
    used: &mut std::collections::HashSet<String>,
    prefix: &str,
    next: &mut usize,
) -> String {
    loop {
        let file = format!("{prefix}_{next}.xml");
        *next += 1;
        if !used.contains(&format!("xl/charts/_rels/{file}.rels"))
            && used.insert(format!("xl/charts/{file}"))
        {
            return file;
        }
    }
}

pub(crate) fn allocate_extended(used: &mut HashSet<String>, next: &mut usize) -> String {
    loop {
        let file = format!("chartEx{next}.xml");
        *next += 1;
        if !used.contains(&format!("xl/charts/_rels/{file}.rels").to_ascii_lowercase())
            && used.insert(format!("xl/charts/{file}").to_ascii_lowercase())
        {
            return file;
        }
    }
}

pub(crate) fn paths(wb: &Workbook) -> Vec<Vec<String>> {
    let mut used = reserved(wb);
    let mut extended = 1;
    wb.sheets
        .iter()
        .enumerate()
        .map(|(idx, sheet)| {
            let mut names = sheet.chart_paths.clone();
            names.truncate(sheet.charts.len());
            let mut next = names.len() + 1;
            while names.len() < sheet.charts.len() {
                let file = if sheet.charts[names.len()].kind.modern() {
                    allocate_extended(&mut used, &mut extended)
                } else {
                    allocate(&mut used, &format!("chart{}", idx + 1), &mut next)
                };
                names.push(format!("xl/charts/{file}"));
            }
            names
        })
        .collect()
}

/// One drawing file name per sheet. Excel numbers chart text boxes and sheet
/// drawings in one series, so a preserved part may already own the usual name.
pub(crate) fn drawing_names(wb: &Workbook) -> Vec<String> {
    let used = reserved(wb);
    let mut next = wb.sheets.len();
    (1..=wb.sheets.len())
        .map(|mut number| loop {
            let file = format!("drawing{number}.xml");
            if !used.contains(&format!("xl/drawings/{file}"))
                && !used.contains(&format!("xl/drawings/_rels/{file}.rels"))
            {
                break file;
            }
            next += 1;
            number = next;
        })
        .collect()
}

/// Split before the closing tag of the root, opening a self-closing root.
/// Also returns the namespace prefix of the root, including its colon.
pub(crate) fn open_root(xml: &str) -> Option<(String, String, String)> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let range = doc.root_element().range();
    let root = &xml[range.clone()];
    let name = root[1..]
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))
        .next()?;
    let prefix = name.rfind(':').map_or("", |i| &name[..=i]).to_owned();
    let rest = &xml[range.end..];
    if let Some(open) = root.strip_suffix("/>") {
        let head = format!("{}{open}>", &xml[..range.start]);
        Some((head, format!("</{name}>{rest}"), prefix))
    } else {
        let end = range.start + root.rfind("</")?;
        Some((xml[..end].to_owned(), xml[end..].to_owned(), prefix))
    }
}

/// A chart that is added to a drawing.
pub(crate) struct Frame<'a> {
    pub anchor: &'a DrawingAnchor,
    /// Its part in the file.
    pub path: &'a str,
    pub extended: bool,
    /// Without it, the number of the object names it.
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
}

pub(crate) fn drawing(sheet: &Sheet, paths: &[String]) -> Result<(String, String)> {
    let raw = sheet.drawing_parts.as_deref();
    let without_lost = raw
        .filter(|_| sheet.lost_drawings)
        .and_then(|p| without_lost(&p.xml, &p.rels));
    let xml = without_lost
        .or_else(|| raw.map(|p| p.xml.to_string()))
        .unwrap_or_else(|| empty_drawing().0);
    let rels = raw
        .map(|p| p.rels.to_string())
        .filter(|rels| !rels.is_empty())
        .unwrap_or_else(|| empty_drawing().1);
    let added = sheet.charts.iter().zip(paths);
    let frames: Vec<Frame<'_>> = added
        .skip(sheet.chart_paths.len())
        .map(|(chart, path)| Frame {
            anchor: &chart.anchor,
            extended: chart.kind.modern(),
            path,
            name: None,
            description: None,
        })
        .collect();
    append_frames(xml, rels, &frames)
}

/// A drawing without anything in it, and its relationships.
pub(crate) fn empty_drawing() -> (String, String) {
    (
        format!(r#"<xdr:wsDr xmlns:xdr="{X}"></xdr:wsDr>"#),
        format!(r#"<Relationships xmlns="{RELS}"></Relationships>"#),
    )
}

/// Add charts to a drawing and to its relationships.
pub(crate) fn append_frames(
    mut xml: String,
    mut rels: String,
    frames: &[Frame<'_>],
) -> Result<(String, String)> {
    if frames.is_empty() {
        return Ok((xml, rels));
    }
    let invalid = || {
        JadawelError::MalformedContent(
            "Cannot append to this drawing without losing existing objects".into(),
        )
    };
    let used: HashSet<u32> = roxmltree::Document::parse(&xml)
        .map_err(|_| invalid())?
        .descendants()
        .filter(|n| n.has_tag_name("cNvPr"))
        .filter_map(|n| n.attribute("id")?.parse().ok())
        .collect();
    let rel_ids: HashSet<String> = roxmltree::Document::parse(&rels)
        .map_err(|_| invalid())?
        .descendants()
        .filter_map(|n| n.attribute("Id").map(str::to_ascii_lowercase))
        .collect();
    // Continue after the highest number, unless that leaves no room.
    let highest = used.iter().max().copied().unwrap_or(0);
    let mut id = if highest < i32::MAX as u32 / 2 {
        highest
    } else {
        0
    };
    let (head, xml_tail, _) = open_root(&xml).ok_or_else(invalid)?;
    xml = head;
    let (head, rel_tail, prefix) = open_root(&rels).ok_or_else(invalid)?;
    rels = head;
    for frame in frames {
        id += 1;
        while used.contains(&id) || rel_ids.contains(&format!("rid{id}")) {
            id += 1;
        }
        let a = frame.anchor.clone().clamped();
        write!(
            xml,
            r#"<xdr:twoCellAnchor xmlns:xdr="{X}" xmlns:a="{A}" xmlns:r="{R}" xmlns:c="{C}">"#
        )
        .unwrap();
        let edges = [
            ("from", a.from_row, a.from_col, a.from_offset),
            ("to", a.to_row, a.to_col, a.to_offset),
        ];
        for (tag, row, col, offset) in edges {
            let emu = |px: f32| (f64::from(px) * 9525.).round();
            let (x, y) = (emu(offset.0), emu(offset.1));
            write!(xml,"<xdr:{tag}><xdr:col>{col}</xdr:col><xdr:colOff>{x}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{y}</xdr:rowOff></xdr:{tag}>").unwrap();
        }
        let attr = crate::table_xml::escape_xml_attr;
        let name = frame.name.map_or_else(|| format!("Chart {id}"), attr);
        let description = frame
            .description
            .map(|text| format!(r#" descr="{}""#, attr(text)));
        let description = description.unwrap_or_default();
        let (ns, tag, kind) = if frame.extended {
            (crate::chart_ex::CX, "cx:chart", crate::chart_ex::REL)
        } else {
            (C, "c:chart", REL)
        };
        let declaration = if frame.extended {
            format!(r#" xmlns:cx="{ns}""#)
        } else {
            String::new()
        };
        write!(xml,r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="{name}"{description}/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{ns}"{declaration}><{tag} r:id="rId{id}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:twoCellAnchor>"#).unwrap();
        write!(
            rels,
            r#"<{prefix}Relationship Id="rId{id}" Type="{kind}" Target="../{}"/>"#,
            frame.path.trim_start_matches("xl/")
        )
        .unwrap();
    }
    xml.push_str(&xml_tail);
    rels.push_str(&rel_tail);
    Ok((xml, rels))
}

fn points(series: &ChartSeries, numeric: bool, format: &str) -> String {
    let mut body = String::new();
    if numeric {
        write!(body, "<c:formatCode>{}</c:formatCode>", escape(format)).unwrap();
    }
    let n = if numeric {
        series.cached_values.len()
    } else {
        series.cached_categories.len()
    };
    write!(body, r#"<c:ptCount val="{n}"/>"#).unwrap();
    for i in 0..n {
        if numeric && series.missing.contains(&i) {
            continue;
        }
        let value = if numeric {
            series.cached_values[i].to_string()
        } else {
            escape(&series.cached_categories[i])
        };
        write!(body, r#"<c:pt idx="{i}"><c:v>{value}</c:v></c:pt>"#).unwrap();
    }
    body
}

pub(crate) fn reference(series: &ChartSeries, numeric: bool, format: &str) -> String {
    let (tag, kind, f) = if numeric {
        ("val", "num", &series.values_formula)
    } else {
        ("cat", "str", &series.categories_formula)
    };
    let data = points(series, numeric, format);
    if let Some(f) = f {
        format!("<c:{tag}><c:{kind}Ref><c:f>{}</c:f><c:{kind}Cache>{data}</c:{kind}Cache></c:{kind}Ref></c:{tag}>",escape(f))
    } else {
        format!("<c:{tag}><c:{kind}Lit>{data}</c:{kind}Lit></c:{tag}>")
    }
}

/// The name of a series: from a cell, or typed.
pub(crate) fn name_xml(series: &ChartSeries) -> Option<String> {
    let name = escape(series.name.as_deref()?);
    Some(match &series.name_formula {
        Some(f) => format!(
            r#"<c:tx><c:strRef><c:f>{}</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>{name}</c:v></c:pt></c:strCache></c:strRef></c:tx>"#,
            escape(f)
        ),
        None => format!("<c:tx><c:v>{name}</c:v></c:tx>"),
    })
}

pub(crate) fn rgb(color: Color) -> String {
    format!("{:02X}{:02X}{:02X}", color.r, color.g, color.b)
}

/// How the slice of a pie looks.
pub(crate) fn slice_xml(index: usize, fill: &str) -> String {
    format!(
        r#"<c:dPt><c:idx val="{index}"/><c:spPr>{fill}<a:ln w="12700"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:ln></c:spPr></c:dPt>"#
    )
}

/// The color of a series in a chart of this kind. `fill` is a `solidFill`, and `color` what
/// is in it. For a line, that includes its points.
pub(crate) fn series_look(kind: ChartKind, color: &str) -> String {
    let fill = format!("<a:solidFill>{color}</a:solidFill>");
    match kind {
        ChartKind::Line => format!(
            r#"<c:spPr><a:ln w="21431">{fill}<a:round/></a:ln></c:spPr><c:marker><c:symbol val="circle"/><c:size val="5"/><c:spPr>{fill}<a:ln><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:ln></c:spPr></c:marker>"#
        ),
        ChartKind::Area => {
            format!(
                "<c:spPr>{}<a:ln w=\"21431\">{fill}</a:ln></c:spPr>",
                fade(color)
            )
        }
        _ => format!("<c:spPr>{fill}</c:spPr>"),
    }
}

/// A fill that fades out downwards.
pub(crate) fn fade(color: &str) -> String {
    let stop = |at: u32, alpha: u32| {
        // The color is one element, with or without something in it.
        let inner = format!(r#"<a:alpha val="{alpha}"/>"#);
        let color = match color.strip_suffix("/>") {
            Some(open) => {
                let name = open[1..].split(' ').next().unwrap_or_default();
                format!("{open}>{inner}</{name}>")
            }
            None => match color.rfind("</") {
                Some(end) => format!("{}{inner}{}", &color[..end], &color[end..]),
                None => color.to_owned(),
            },
        };
        format!(r#"<a:gs pos="{at}">{color}</a:gs>"#)
    };
    format!(
        r#"<a:gradFill><a:gsLst>{}{}</a:gsLst><a:lin ang="5400000" scaled="0"/></a:gradFill>"#,
        stop(0, 72_000),
        stop(100_000, 8_000)
    )
}

/// A color of our own as the file has it.
pub(crate) fn own_color(index: usize, pie: bool) -> String {
    let color = rgb(crate::chart::series_color(index, pie));
    format!(r#"<a:srgbClr val="{color}"/>"#)
}

/// A whole series. `id` is its number in the file and `order` its place among the others.
pub(crate) fn numeric_ref(tag: &str, formula: Option<&str>, values: Vec<f64>) -> String {
    let data = ChartSeries {
        values_formula: formula.map(str::to_owned),
        cached_values: values,
        ..Default::default()
    };
    reference(&data, true, "General")
        .replace("<c:val>", &format!("<c:{tag}>"))
        .replace("</c:val>", &format!("</c:{tag}>"))
}
pub(crate) fn xy_ref(s: &ChartSeries, y: bool, fmt: &str) -> String {
    if y {
        return reference(s, true, fmt).replace("c:val>", "c:yVal>");
    }
    numeric_ref(
        "xVal",
        s.categories_formula.as_deref(),
        s.cached_categories
            .iter()
            .enumerate()
            .map(|(i, x)| {
                x.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or((i + 1) as f64)
            })
            .collect(),
    )
}
pub(crate) fn trend_xml(t: Trend, eq: bool, r2: bool) -> String {
    use Trend::*;
    let (kind, option) = match t {
        Linear => ("linear", String::new()),
        Power => ("power", String::new()),
        Logarithmic => ("log", String::new()),
        Exponential => ("exp", String::new()),
        Polynomial(n) => ("poly", format!(r#"<c:order val="{}"/>"#, n.clamp(2, 6))),
        MovingAverage(n) => (
            "movingAvg",
            format!(r#"<c:period val="{}"/>"#, n.clamp(2, 255)),
        ),
    };
    format!(
        r#"<c:trendline><c:trendlineType val="{kind}"/>{option}<c:dispRSqr val="{}"/><c:dispEq val="{}"/></c:trendline>"#,
        u8::from(r2),
        u8::from(eq)
    )
}
pub(crate) fn errors_xml(e: &Errors, x: bool, side: i8) -> String {
    use Errors::*;
    let val = |v: &f64| format!(r#"<c:val val="{v}"/>"#);
    let (kind, data) = match e {
        Fixed(v) => ("fixedVal", val(v)),
        Percentage(v) => ("percentage", val(v)),
        Deviation(v) => ("stdDev", val(v)),
        Standard => ("stdErr", String::new()),
        Custom { plus, minus } => (
            "cust",
            numeric_ref("plus", None, plus.clone()) + &numeric_ref("minus", None, minus.clone()),
        ),
    };
    let dir = if x { "x" } else { "y" };
    let which = match side {
        1 => "plus",
        -1 => "minus",
        _ => "both",
    };
    format!(
        r#"<c:errBars><c:errDir val="{dir}"/><c:errBarType val="{which}"/><c:errValType val="{kind}"/>{data}</c:errBars>"#
    )
}
pub(crate) const TABLE: &str = r#"<c:dTable><c:showHorzBorder val="1"/><c:showVertBorder val="1"/><c:showOutline val="1"/><c:showKeys val="1"/></c:dTable>"#;
pub(crate) fn series_xml(
    kind: ChartKind,
    id: usize,
    order: usize,
    series: &ChartSeries,
    format: &str,
) -> String {
    let mut xml = format!(r#"<c:ser><c:idx val="{id}"/><c:order val="{order}"/>"#);
    xml.extend(name_xml(series));
    use ChartKind::*;
    match kind.base() {
        Pie | Doughnut => {
            for i in 0..series.cached_values.len() {
                let fill = format!("<a:solidFill>{}</a:solidFill>", own_color(i, true));
                xml.push_str(&slice_xml(i, &fill));
            }
        }
        StockOhlc => xml.push_str(r#"<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>"#),
        Scatter if kind == Scatter => {
            xml.push_str(r#"<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>"#);
            xml.push_str(r#"<c:marker><c:symbol val="circle"/></c:marker>"#);
        }
        Scatter | Radar => xml.push_str(&series_look(Line, &own_color(id, false))),
        base => xml.push_str(&series_look(base, &own_color(id, false))),
    }
    if kind.supports_analysis() {
        if let Some(t) = series.trend {
            xml.push_str(&trend_xml(t, series.equation, series.r_squared));
        }
        if let Some(e) = &series.errors {
            xml.push_str(&errors_xml(e, series.error_x, series.error_side));
        }
    }
    if kind.xy() {
        xml.push_str(&xy_ref(series, false, format));
        xml.push_str(&xy_ref(series, true, format));
        if kind == Bubble {
            let sizes = if series.sizes.is_empty() {
                vec![1.; series.cached_values.len()]
            } else {
                series.sizes.clone()
            };
            xml.push_str(&numeric_ref(
                "bubbleSize",
                series.size_formula.as_deref(),
                sizes,
            ));
        } else {
            write!(
                xml,
                r#"<c:smooth val="{}"/>"#,
                u8::from(kind == ScatterSmooth)
            )
            .unwrap();
        }
    } else {
        xml.push_str(&reference(series, false, format));
        xml.push_str(&reference(series, true, format));
    }
    xml.push_str("</c:ser>");
    xml
}

fn original(xml: &str, chart: &ChartModel, stored: &ChartModel) -> Result<String> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| JadawelError::MalformedContent(e.to_string()))?;
    let mut edits = Vec::new();
    if chart.title != stored.title {
        if let Some(text) = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name((C, "chart")))
            .and_then(|n| n.children().find(|n| n.has_tag_name((C, "title"))))
            .and_then(|n| n.descendants().find(|t| t.has_tag_name((A, "t"))))
            .and_then(|t| t.first_child())
        {
            edits.push((
                text.range(),
                escape(chart.title.as_deref().unwrap_or_default()),
            ));
        }
    }
    for (node, (series, prev)) in doc
        .descendants()
        .filter(|n| n.has_tag_name("ser"))
        .zip(chart.series.iter().zip(&stored.series))
    {
        if series.name != prev.name {
            if let Some(tx) = node.children().find(|c| c.has_tag_name("tx")) {
                if let Some(v) = tx
                    .descendants()
                    .find(|n| n.has_tag_name("v"))
                    .and_then(|n| n.first_child())
                {
                    edits.push((
                        v.range(),
                        escape(series.name.as_deref().unwrap_or_default()),
                    ));
                }
            }
        }
        if series.group.xy() {
            for (tag, changed) in [
                (
                    "xVal",
                    series.cached_categories != prev.cached_categories
                        || series.categories_formula != prev.categories_formula,
                ),
                (
                    "yVal",
                    series.cached_values != prev.cached_values
                        || series.missing != prev.missing
                        || series.values_formula != prev.values_formula,
                ),
                (
                    "bubbleSize",
                    series.sizes != prev.sizes || series.size_formula != prev.size_formula,
                ),
            ] {
                if !changed {
                    continue;
                }
                if let Some(old) = node.children().find(|n| n.has_tag_name(tag)) {
                    let data = if tag == "bubbleSize" {
                        numeric_ref(tag, series.size_formula.as_deref(), series.sizes.clone())
                    } else {
                        xy_ref(series, tag == "yVal", "General")
                    };
                    edits.push((
                        old.range(),
                        data.replacen('>', &format!(r#" xmlns:c="{C}">"#), 1),
                    ));
                }
            }
            continue;
        }
        for (numeric, formula) in [
            (true, &series.values_formula),
            (false, &series.categories_formula),
        ] {
            let Some(child) = node
                .children()
                .find(|c| c.has_tag_name(if numeric { "val" } else { "cat" }))
            else {
                continue;
            };
            {
                if let (Some(f), Some(text)) = (
                    formula,
                    child
                        .descendants()
                        .find(|n| n.has_tag_name("f"))
                        .and_then(|n| n.first_child()),
                ) {
                    if text.text() != Some(f.as_str()) {
                        edits.push((text.range(), escape(f)));
                    }
                }
            }
            let changed = if numeric {
                series.cached_values != prev.cached_values || series.missing != prev.missing
            } else {
                series.cached_categories != prev.cached_categories
            };
            if changed {
                let tag = if numeric { "numCache" } else { "strCache" };
                if let Some(cache) = child.descendants().find(|n| n.has_tag_name(tag)) {
                    edits.push((
                        cache.range(),
                        format!(
                            r#"<c:{tag} xmlns:c="{C}">{}</c:{tag}>"#,
                            points(
                                series,
                                numeric,
                                cache
                                    .children()
                                    .find(|n| n.has_tag_name("formatCode"))
                                    .and_then(|n| n.text())
                                    .unwrap_or("General")
                            )
                        ),
                    ));
                }
            }
        }
    }
    edits.sort_by_key(|e| e.0.start);
    let mut result = String::new();
    let mut pos = 0;
    for (range, data) in edits {
        if range.start < pos {
            continue;
        }
        result.push_str(&xml[pos..range.start]);
        result.push_str(&data);
        pos = range.end;
    }
    result.push_str(&xml[pos..]);
    Ok(result)
}

/// What a chart takes in the file without refreshed values.
fn least_bytes(sheet: &Sheet, i: usize) -> usize {
    sheet
        .chart_parts
        .get(i)
        .map_or_else(|| new_chart_bytes(&sheet.charts[i]), |raw| raw.len())
}

/// Room for refreshed chart values in a saved file. Everything that has to be
/// saved is taken off first, so that opening the file again drops no drawing.
pub(crate) struct SaveRoom {
    bytes: usize,
    /// Opening also limits the charts it shows, counting one for every sheet it is on.
    shown: usize,
    /// Room in the compressed file.
    packed: usize,
    /// How many sheets show a chart, by its path in lower case.
    uses: HashMap<String, usize>,
}

/// Text of a chart takes at most a third of its size in the file. Tags alone
/// take up more than half of it, and compress to almost nothing.
const CHART_COMPRESSION: usize = 3;

impl SaveRoom {
    pub(crate) fn new(wb: &Workbook, paths: &[Vec<String>]) -> Self {
        let mut uses: HashMap<String, usize> = HashMap::new();
        let mut shown = 0usize;
        for (sheet, paths) in wb.sheets.iter().zip(paths) {
            for (i, path) in paths.iter().enumerate() {
                *uses.entry(path.to_ascii_lowercase()).or_default() += 1;
                shown += least_bytes(sheet, i);
            }
        }
        let stored = stored_bytes(wb);
        let mut seen = HashSet::new();
        let binary: usize = wb
            .sheets
            .iter()
            .filter_map(|sheet| sheet.drawing_parts.as_deref())
            .flat_map(|drawing| &drawing.files)
            .filter(|(path, _)| !(path.ends_with(".xml") || path.ends_with(".rels")))
            .filter(|(path, _)| seen.insert(path.to_ascii_lowercase()))
            .map(|(_, bytes)| bytes.len())
            .sum();
        let packed = binary + stored.saturating_sub(binary) / CHART_COMPRESSION;
        Self {
            bytes: MAX_STORED_BYTES.saturating_sub(stored),
            shown: MAX_STORED_BYTES.saturating_sub(shown),
            packed: (crate::security::MAX_DRAWING_INPUT_BYTES as usize).saturating_sub(packed),
            uses,
        }
    }

    pub(crate) fn picture(&mut self, growth: usize) -> Result<()> {
        if growth > self.bytes || growth > self.packed {
            return Err(crate::edit::drawings_too_large());
        }
        self.bytes -= growth;
        self.packed -= growth;
        Ok(())
    }

    /// Take the room for a part that grows, unless there is not enough left.
    fn take(&mut self, path: &str, grown: usize) -> bool {
        let uses = self.uses.get(&path.to_ascii_lowercase()).copied();
        let shown = grown.saturating_mul(uses.unwrap_or(1));
        let packed = grown.div_ceil(CHART_COMPRESSION);
        if grown > self.bytes || shown > self.shown || packed > self.packed {
            return false;
        }
        self.bytes -= grown;
        self.shown -= shown;
        self.packed -= packed;
        true
    }
}

/// The chart as it is saved. Values that are refreshed from the cells use up
/// `room`; if they do not fit, Excel reads them from the cells instead.
pub(crate) fn part(
    book: &Workbook,
    sheet: &Sheet,
    i: usize,
    path: &str,
    room: &mut SaveRoom,
) -> Result<Arc<str>> {
    let raw = sheet.chart_parts.get(i);
    let stored = least_bytes(sheet, i);
    let current = generate(book, sheet, i, true).ok().filter(|xml| {
        xml.len() <= MAX_PART_BYTES
            && xml.matches('<').count() <= SecurityLimits::default().max_xml_nodes
            && room.take(path, xml.len().saturating_sub(stored))
    });
    match (current, raw) {
        (Some(xml), _) => Ok(xml.into()),
        (None, Some(raw)) => Ok(raw.clone()),
        (None, None) => generate(book, sheet, i, false).map(Into::into),
    }
}

/// Bytes that the drawing parts of this workbook take when it is saved, apart
/// from refreshed chart values.
pub(crate) fn stored_bytes(wb: &Workbook) -> usize {
    let mut seen = HashSet::new();
    let mut total = 0usize;
    for sheet in &wb.sheets {
        for (path, len) in sheet
            .chart_paths
            .iter()
            .zip(sheet.chart_parts.iter().map(|p| p.len()))
        {
            if seen.insert(path.to_ascii_lowercase()) {
                total += len;
            }
        }
        let new = sheet.charts.iter().skip(sheet.chart_paths.len());
        total += new.map(new_chart_bytes).sum::<usize>();
        if let Some(drawing) = &sheet.drawing_parts {
            total += drawing.xml.len() + drawing.rels.len();
            for (path, bytes) in &drawing.files {
                if seen.insert(path.to_ascii_lowercase()) {
                    total += bytes.len();
                }
            }
        }
    }
    total
}

/// Whether one more chart still fits in the file.
pub(crate) fn has_room_for_chart(wb: &Workbook) -> bool {
    stored_bytes(wb) + NEW_CHART_BYTES <= MAX_STORED_BYTES
}

pub(crate) fn advanced_plot(
    kind: ChartKind,
    series: &[ChartSeries],
    rtl: bool,
    fmt: &str,
    table: bool,
) -> Result<String> {
    use ChartKind::*;
    let mut xml = String::from("<c:plotArea><c:layout/>");
    let split = series
        .iter()
        .position(|s| s.secondary)
        .unwrap_or(series.len());
    for (start, end) in [(0, split), (split, series.len())] {
        if start == end {
            continue;
        }
        let k = if split == series.len() {
            kind
        } else {
            series[start].group
        };
        let base = k.base();
        let grouping = if k.percent() {
            "percentStacked"
        } else if k.stacked() {
            "stacked"
        } else if matches!(base, Bar | Column) {
            "clustered"
        } else {
            "standard"
        };
        let tag = match base {
            Bar | Column => "barChart",
            Line => "lineChart",
            Area => "areaChart",
            Scatter => "scatterChart",
            Pie => "pieChart",
            Doughnut => "doughnutChart",
            Radar => "radarChart",
            Bubble => "bubbleChart",
            StockOhlc => "stockChart",
            _ => {
                return Err(JadawelError::MalformedContent(
                    "Unsupported chart group".into(),
                ))
            }
        };
        write!(xml, "<c:{tag}>").unwrap();
        if matches!(base, Column | Bar) {
            let d = if base == Bar { "bar" } else { "col" };
            write!(xml, r#"<c:barDir val="{d}"/>"#).unwrap();
        }
        match base {
            Bar | Column | Area | Line => write!(xml, r#"<c:grouping val="{grouping}"/>"#).unwrap(),
            Scatter => {
                let style = match k {
                    ScatterStraight => "lineMarker",
                    ScatterSmooth => "smoothMarker",
                    _ => "marker",
                };
                write!(xml, r#"<c:scatterStyle val="{style}"/>"#).unwrap();
            }
            Radar => xml.push_str(r#"<c:radarStyle val="marker"/>"#),
            Pie | Doughnut => xml.push_str(r#"<c:varyColors val="1"/>"#),
            _ => {}
        }
        for (i, s) in series.iter().enumerate().take(end).skip(start) {
            xml.push_str(&series_xml(k, i, i, s, fmt));
            if xml.len() > MAX_PART_BYTES {
                return Err(JadawelError::SecurityLimit(
                    "Chart exceeds part budget".into(),
                ));
            }
        }
        match base {
            Bar | Column if k.stacked() => xml.push_str(r#"<c:overlap val="100"/>"#),
            Doughnut => xml.push_str(r#"<c:holeSize val="50"/>"#),
            StockOhlc => {
                xml.push_str("<c:hiLowLines/>");
                if end - start == 4 {
                    xml.push_str(r#"<c:upDownBars><c:gapWidth val="100"/><c:upBars/><c:downBars/></c:upDownBars>"#);
                }
            }
            _ => {}
        }
        if !matches!(base, Pie | Doughnut) {
            let id = if start == 0 { 1 } else { 3 };
            write!(xml, r#"<c:axId val="{id}"/><c:axId val="{}"/>"#, id + 1).unwrap();
        }
        write!(xml, "</c:{tag}>").unwrap();
    }
    if !matches!(kind, Pie | Doughnut) {
        for pair in 0..=usize::from(split < series.len()) {
            let bar = kind.base() == Bar;
            let side = if rtl ^ (pair == 1) { "r" } else { "l" };
            for value in [false, true] {
                let tag = if value || kind.xy() { "valAx" } else { "catAx" };
                let id = 1 + pair * 2 + usize::from(value);
                let cross = 1 + pair * 2 + usize::from(!value);
                let pos = if value ^ bar { side } else { "b" };
                let dir = if rtl && value == bar {
                    "maxMin"
                } else {
                    "minMax"
                };
                let hidden = u8::from(pair == 1 && !value);
                write!(xml,r#"<c:{tag}><c:axId val="{id}"/><c:scaling><c:orientation val="{dir}"/></c:scaling><c:delete val="{hidden}"/><c:axPos val="{pos}"/>"#).unwrap();
                if value && pair == 0 {
                    xml.push_str("<c:majorGridlines/>");
                }
                if value && kind.percent() {
                    xml.push_str(r#"<c:numFmt formatCode="0%" sourceLinked="0"/>"#);
                }
                write!(xml, r#"<c:crossAx val="{cross}"/>"#).unwrap();
                if pair == 1 && value {
                    xml.push_str(r#"<c:crosses val="max"/>"#);
                }
                write!(xml, "</c:{tag}>").unwrap();
            }
        }
    }
    if table {
        xml.push_str(TABLE);
    }
    xml.push_str("</c:plotArea>");
    Ok(xml)
}

pub(crate) fn generate(
    book: &Workbook,
    sheet: &Sheet,
    i: usize,
    with_values: bool,
) -> Result<String> {
    let stored = &sheet.charts[i];
    let mut chart = stored.workbook_cache(book, sheet);
    if !with_values {
        for series in &mut chart.series {
            series.cached_values.clear();
            series.cached_categories.clear();
            series.modern.parents.clear();
            series.sizes.clear();
            series.missing.clear();
        }
    }
    if let Some(raw) = sheet.chart_parts.get(i) {
        let original_chart = sheet
            .chart_baselines
            .get(i)
            .and_then(|e| e.as_deref())
            .unwrap_or(stored);
        if chart.kind.modern() {
            return Ok(crate::chart_ex::refresh(raw, &chart, original_chart));
        }
        return original(raw, &chart, original_chart);
    }
    fresh(book, sheet, chart)
}

/// The part of a chart that has none yet. Its values are in the model.
pub(crate) fn fresh(book: &Workbook, sheet: &Sheet, mut chart: ChartModel) -> Result<String> {
    if chart.kind.modern() {
        return Ok(crate::chart_ex::generate(&chart));
    }
    // A model supplied without a DrawingML part may have only series references.
    // Keep the original column fallback here, after imported parts have been handled.
    if matches!(chart.kind, ChartKind::Unknown | ChartKind::Surface) {
        chart.kind = ChartKind::Column;
    }
    let fmt = chart.number_format(book, sheet).unwrap_or("General");
    let (tag, options) = match chart.kind {
        ChartKind::Line => ("lineChart", r#"<c:grouping val="standard"/>"#),
        ChartKind::Area => ("areaChart", r#"<c:grouping val="standard"/>"#),
        ChartKind::Pie => ("pieChart", r#"<c:varyColors val="1"/>"#),
        ChartKind::Bar => (
            "barChart",
            r#"<c:barDir val="bar"/><c:grouping val="clustered"/>"#,
        ),
        _ => (
            "barChart",
            r#"<c:barDir val="col"/><c:grouping val="clustered"/>"#,
        ),
    };
    let mut xml = format!(r#"<c:chartSpace xmlns:c="{C}" xmlns:a="{A}"><c:chart>"#);
    if let Some(title) = &chart.title {
        write!(xml,"<c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></c:rich></c:tx></c:title>",escape(title)).unwrap();
    }
    if !matches!(
        chart.kind,
        ChartKind::Line | ChartKind::Area | ChartKind::Pie | ChartKind::Column
    ) {
        xml.push_str(&advanced_plot(
            chart.kind,
            &chart.series,
            sheet.right_to_left,
            fmt,
            chart.look.data_table,
        )?);
    } else {
        write!(xml, "<c:plotArea><c:layout/><c:{tag}>{options}").unwrap();
        for (id, s) in chart.series.iter().enumerate() {
            xml.push_str(&series_xml(chart.kind, id, id, s, fmt));
            if xml.len() > MAX_PART_BYTES {
                return Err(JadawelError::SecurityLimit(
                    "Chart exceeds part budget".into(),
                ));
            }
        }
        if chart.kind == ChartKind::Pie {
            xml.push_str(r#"<c:dLbls><c:showVal val="0"/><c:showPercent val="1"/></c:dLbls>"#);
        }
        if chart.kind == ChartKind::Column {
            if chart.series.len() == 1 && chart.series[0].cached_values.len() <= 6 {
                xml.push_str(r#"<c:dLbls><c:dLblPos val="outEnd"/><c:showVal val="1"/></c:dLbls>"#);
            }
            xml.push_str(r#"<c:gapWidth val="67"/>"#);
        }
        if chart.kind != ChartKind::Pie {
            xml.push_str(r#"<c:axId val="1"/><c:axId val="2"/>"#);
        }
        write!(xml, "</c:{tag}>").unwrap();
        if chart.kind != ChartKind::Pie {
            let dir = if sheet.right_to_left {
                "maxMin"
            } else {
                "minMax"
            };
            let code = escape(fmt).replace('"', "&quot;");
            let axis = if sheet.right_to_left { "r" } else { "l" };
            write!(xml,r#"<c:catAx><c:axId val="1"/><c:scaling><c:orientation val="{dir}"/></c:scaling><c:delete val="0"/><c:axPos val="b"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="{axis}"/><c:majorGridlines/><c:numFmt formatCode="{code}" sourceLinked="1"/><c:crossAx val="1"/><c:crosses val="autoZero"/></c:valAx>"#).unwrap();
        }
        xml.push_str("</c:plotArea>");
    }
    if chart.show_legend {
        // The one of a pie is beside it.
        let place = match (chart.kind, sheet.right_to_left) {
            (ChartKind::Pie, false) => "r",
            (ChartKind::Pie, true) => "l",
            _ => "b",
        };
        write!(
            xml,
            r#"<c:legend><c:legendPos val="{place}"/><c:overlay val="0"/></c:legend>"#
        )
        .unwrap();
    }
    if let Some(s) = chart.series.first() {
        let blanks = match s.blanks {
            ChartBlanks::Gap => "gap",
            ChartBlanks::Span => "span",
            ChartBlanks::Zero => "zero",
        };
        write!(
            xml,
            r#"<c:plotVisOnly val="{}"/><c:dispBlanksAs val="{blanks}"/>"#,
            u8::from(!s.plot_hidden)
        )
        .unwrap();
    }
    xml.push_str("</c:chart></c:chartSpace>");
    Ok(xml)
}

/// Whether edits rewrite this part, going by its content type and not its name.
pub(crate) fn is_rewritten(drawing: &DrawingParts, path: &str) -> bool {
    drawing
        .types
        .get(&format!("/{path}"))
        .is_some_and(|ty| ty.contains("drawingml.chart") || ty.contains("ms-office.chartex"))
}

/// A part before an edit, and its new text if that differs.
type RewrittenPart = (Arc<[u8]>, Option<Arc<str>>);

/// Show every text that a [`Rewriter`] would change on this sheet.
pub(crate) fn each_reference(sheet: &Sheet, see: impl Fn(&str)) {
    for series in sheet.charts.iter().flat_map(|c| &c.series) {
        let formulas = [
            &series.categories_formula,
            &series.values_formula,
            &series.size_formula,
            &series.name_formula,
        ];
        for f in formulas.into_iter().flatten() {
            see(f);
        }
    }
    let same = |text: &str| {
        see(text);
        text.to_owned()
    };
    for raw in &sheet.chart_parts {
        rewrite_xml(raw, false, &same);
    }
    if let Some(drawing) = &sheet.drawing_parts {
        rewrite_xml(&drawing.xml, false, &same);
        let files = drawing.files.iter();
        for (_, bytes) in files.filter(|(path, _)| is_rewritten(drawing, path)) {
            if let Ok(xml) = std::str::from_utf8(bytes) {
                rewrite_xml(xml, false, &same);
            }
        }
    }
}

/// Rewrites the drawing parts of all sheets for one edit. A part that sheets share
/// is one part in the file too, so it is rewritten once and stays shared.
#[derive(Default)]
pub(crate) struct Rewriter {
    /// The sheet is a copy, which refers to itself now.
    is_copy: bool,
    /// By address. The original is kept so that its address is not used again.
    parts: HashMap<*const u8, RewrittenPart>,
    drawings: HashMap<*const u8, (Arc<str>, Vec<Arc<str>>)>,
    bytes: usize,
    too_large: bool,
}

impl Rewriter {
    pub fn for_a_copy() -> Self {
        Self {
            is_copy: true,
            ..Self::default()
        }
    }

    fn new_text(&mut self, xml: String) -> Option<Arc<str>> {
        self.bytes = self.bytes.saturating_add(xml.len());
        self.too_large |= xml.len() > MAX_PART_BYTES || self.bytes > MAX_STORED_BYTES;
        (!self.too_large).then(|| xml.into())
    }

    fn part(&mut self, bytes: &Arc<[u8]>, transform: &impl Fn(&str) -> String) -> Option<Arc<str>> {
        if let Some((_, new)) = self.parts.get(&bytes.as_ptr()) {
            return new.clone();
        }
        let new = std::str::from_utf8(bytes)
            .ok()
            .filter(|_| !self.too_large)
            .and_then(|xml| rewrite_xml(xml, self.is_copy, transform))
            .and_then(|xml| self.new_text(xml));
        self.parts
            .insert(bytes.as_ptr(), (bytes.clone(), new.clone()));
        new
    }

    /// Sheets may start with the same drawing but have their own from then on.
    fn drawing(&mut self, old: &Arc<str>, transform: &impl Fn(&str) -> String) -> Option<Arc<str>> {
        if self.too_large {
            return None;
        }
        let xml = rewrite_xml(old, self.is_copy, transform)?;
        let same = self
            .drawings
            .get(&old.as_ptr())
            .and_then(|(_, made)| made.iter().find(|m| ***m == *xml));
        if let Some(same) = same {
            return Some(same.clone());
        }
        let new = self.new_text(xml)?;
        self.drawings
            .entry(old.as_ptr())
            .or_insert_with(|| (old.clone(), Vec::new()))
            .1
            .push(new.clone());
        Some(new)
    }

    /// Include series titles, nested references and additional series types
    /// from imported chart parts that the native preview does not interpret.
    pub(crate) fn sheet(&mut self, sheet: &mut Sheet, transform: impl Fn(&str) -> String) {
        for series in sheet.charts.iter_mut().flat_map(|c| &mut c.series) {
            for f in [
                &mut series.categories_formula,
                &mut series.values_formula,
                &mut series.size_formula,
                &mut series.name_formula,
            ]
            .into_iter()
            .flatten()
            {
                *f = transform(f);
            }
        }
        for raw in &mut sheet.chart_parts {
            if let Some(xml) = self.part(&raw.clone().into(), &transform) {
                *raw = xml;
            }
        }
        let Some(drawing) = sheet.drawing_parts.as_mut() else {
            return;
        };
        // Linked shapes, and charts inside a group, which are kept as files.
        let xml = self.drawing(&drawing.xml, &transform);
        let files: Vec<(String, Arc<[u8]>)> = drawing
            .files
            .iter()
            .filter(|(path, _)| is_rewritten(drawing, path))
            .filter_map(|(path, bytes)| Some((path.clone(), self.part(bytes, &transform)?.into())))
            .collect();
        if xml.is_none() && files.is_empty() {
            return;
        }
        let drawing = Arc::make_mut(drawing);
        if let Some(xml) = xml {
            drawing.xml = xml;
        }
        drawing.files.extend(files);
    }

    /// Tell the edit that drawings changed, and whether they became too large.
    pub(crate) fn finish(self, wb: &mut Workbook) {
        if self.too_large {
            wb.drawing_change = DrawingChange::TooLarge;
        } else if self.bytes > 0 && wb.drawing_change == DrawingChange::None {
            wb.drawing_change = DrawingChange::Rewritten;
        }
    }
}

/// Remove objects whose relationship is gone, because Excel refuses a drawing
/// that refers to a missing part. `None` if there is nothing to remove.
pub(crate) fn without_lost(xml: &str, rels: &str) -> Option<String> {
    let limits = SecurityLimits::default();
    let kept = roxmltree::Document::parse(rels).ok();
    let kept: HashSet<&str> = kept
        .iter()
        .flat_map(|d| d.descendants().filter_map(|n| n.attribute("Id")))
        .collect();
    let doc = parse_xml_safe("drawing", xml, &limits).ok()?;
    let mut edits = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        for attribute in node.attributes().filter(|a| {
            a.namespace().is_some_and(|n| n.ends_with("/relationships"))
                && !a.value().is_empty()
                && !kept.contains(a.value())
        }) {
            // A link, an extension or a whole object can go. Anything else, such as
            // the picture that fills a shape, loses only the reference.
            let object = node.ancestors().find(|n| {
                matches!(
                    n.tag_name().name(),
                    "hlinkClick"
                        | "hlinkHover"
                        | "hlinkMouseOver"
                        | "externalData"
                        | "userShapes"
                        | "pic"
                        | "graphicFrame"
                        | "contentPart"
                ) || (n.tag_name().name() == "ext" && n.has_attribute("uri"))
            });
            // The root of a text box part is called `userShapes` too.
            let Some(mut object) = object.filter(|n| *n != doc.root_element()) else {
                edits.push((attribute.range(), String::new()));
                continue;
            };
            while let Some(parent) = object.parent() {
                let name = parent.tag_name().name();
                if !(name.ends_with("Anchor") || matches!(name, "Choice" | "AlternateContent")) {
                    break;
                }
                object = parent;
            }
            edits.push((object.range(), String::new()));
        }
    }
    (!edits.is_empty()).then(|| crate::drawing_shift::apply_edits(doc.input_text(), edits))
}

/// Rewrite chart references and the cell links of shapes. `None` if nothing changed.
/// `[Book.xlsx]Sheet!Table` after an edit, or `None` if the sheet is deleted.
fn pivot_table_name(old: &str, transform: &impl Fn(&str) -> String) -> Option<String> {
    const ALL: &str = "!$A:$XFD";
    let Some((place, table)) = old.rsplit_once('!') else {
        return Some(old.to_owned());
    };
    let inner = place.strip_prefix('\'').and_then(|p| p.strip_suffix('\''));
    let plain = inner.map_or(place.to_owned(), |inner| inner.replace("''", "'"));
    let at = plain.rfind(']').map_or(0, |end| end + 1);
    let (book, sheet) = plain.split_at(at);
    // Only a new name or the end of the sheet changes all of its cells.
    let quoted = format!("'{}'{ALL}", sheet.replace('\'', "''"));
    let new = transform(&quoted);
    if new == quoted {
        return Some(old.to_owned());
    }
    let new = new.strip_suffix(ALL)?;
    let new = match new.strip_prefix('\'').and_then(|n| n.strip_suffix('\'')) {
        Some(inner) => inner.replace("''", "'"),
        None => new.to_owned(),
    };
    let place = format!("{book}{new}");
    Some(match inner {
        Some(_) => format!("'{}'!{table}", place.replace('\'', "''")),
        None => format!("{place}!{table}"),
    })
}

fn rewrite_xml(raw: &str, is_copy: bool, transform: &impl Fn(&str) -> String) -> Option<String> {
    let doc = roxmltree::Document::parse(raw).ok()?;
    let mut edits = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        if let Some(link) = node.attribute_node("textlink") {
            let new = transform(link.value());
            if new != link.value() {
                edits.push((
                    link.range_value(),
                    crate::table_xml::escape_xml_attr_formula(&new),
                ));
            }
        }
        let tag = node.tag_name();
        // Covers the chart namespace, its 2012 extension and the 2014 chart types.
        let is_chart = tag
            .namespace()
            .is_some_and(|n| n.ends_with("/chart") || n.ends_with("/chartex"));
        // A copied sheet has no pivot tables, so its charts show those of the original.
        let source = node.parent_element().filter(|_| is_chart && !is_copy);
        let source = source.filter(|p| p.tag_name().name() == "pivotSource");
        if let Some(source) = source.filter(|_| tag.name() == "name") {
            // The pivot table that the chart shows.
            let old = node.text().unwrap_or_default();
            match pivot_table_name(old, transform) {
                Some(new) if new == old => {}
                Some(new) => edits.extend(node.first_child().map(|t| (t.range(), escape(&new)))),
                None => edits.push((source.range(), String::new())),
            }
            continue;
        }
        if !is_chart || !matches!(tag.name(), "f" | "sqref") {
            continue;
        }
        let Some(text) = node.first_child().filter(|c| c.is_text()) else {
            continue;
        };
        let old = text.text().unwrap_or_default();
        let new = transform(old);
        if new != old {
            edits.push((text.range(), escape(&new)));
        }
    }
    (!edits.is_empty()).then(|| crate::drawing_shift::apply_edits(raw, edits))
}

/// A copied sheet gets its own chart parts. Other parts can be shared only if
/// they are pictures: Excel refuses two charts with one style part, for example.
pub(crate) fn can_copy(sheet: &Sheet) -> bool {
    sheet.drawing_parts.as_ref().is_none_or(|drawing| {
        drawing.files.keys().all(|path| {
            path.ends_with(".rels")
                || drawing
                    .types
                    .get(&format!("/{path}"))
                    .is_some_and(|ty| ty.starts_with("image/"))
        })
    })
}

/// A copied worksheet needs independent chart parts. Keep all other drawing
/// targets and the original anchor XML, including image and shape IDs.
pub(crate) fn copy_targets(sheet: &mut Sheet, wb: &Workbook) {
    let Some(raw) = sheet.drawing_parts.as_mut() else {
        return;
    };
    let drawing = std::sync::Arc::make_mut(raw);
    let Ok(doc) = roxmltree::Document::parse(&drawing.rels) else {
        return;
    };
    let mut used = reserved(wb);
    let mut next = 1;
    let mut rels = drawing.rels.to_string();
    let mut edits = Vec::new();
    for node in doc.root_element().children().filter(|n| n.is_element()) {
        let Some(target) = node.attribute_node("Target") else {
            continue;
        };
        let Ok(path) = crate::security::resolve_ooxml_target("xl/drawings", target.value()) else {
            continue;
        };
        let Some(i) = sheet.chart_paths.iter().position(|p| p == &path) else {
            continue;
        };
        let file = if sheet.charts[i].kind.modern() {
            allocate_extended(&mut used, &mut next)
        } else {
            allocate(
                &mut used,
                &format!("copy{}", wb.sheets.len() + 1),
                &mut next,
            )
        };
        if let Some(old) = path.rsplit('/').next() {
            if let Some(bytes) = drawing.files.remove(&format!("xl/charts/_rels/{old}.rels")) {
                drawing
                    .files
                    .insert(format!("xl/charts/_rels/{file}.rels"), bytes);
            }
        }
        sheet.chart_paths[i] = format!("xl/charts/{file}");
        edits.push((target.range_value(), format!("../charts/{file}")));
    }
    for (range, value) in edits.into_iter().rev() {
        rels.replace_range(range, &value);
    }
    drawing.rels = rels.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_preserved_part_on_a_later_sheet_reserves_its_name() {
        let mut session = crate::EditSession::new_blank(false);
        session.set_cell_input(0, 1, 1, "7").unwrap();
        session
            .insert_chart(0, MergedRange::clamped(0, 0, 1, 1), ChartKind::Column)
            .unwrap();
        session.add_sheet("Other", false).unwrap();
        let mut book = session.workbook().clone();
        let mut drawing = DrawingParts::default();
        drawing.files.insert(
            "xl/charts/chart1_1.xml".into(),
            std::sync::Arc::from(&b"preserved"[..]),
        );
        book.sheets[1].drawing_parts = Some(drawing.into());
        assert_eq!(paths(&book)[0], ["xl/charts/chart1_2.xml"]);
    }

    fn sheets_sharing(xml: &str, sheets: usize) -> Workbook {
        let mut session = crate::EditSession::new_blank(false);
        for n in 1..sheets {
            session.add_sheet(&format!("Other{n}"), false).unwrap();
        }
        let mut book = session.workbook().clone();
        let part: Arc<[u8]> = Arc::from(xml.as_bytes());
        for sheet in &mut book.sheets {
            let mut drawing = DrawingParts::default();
            let path = "xl/charts/chart1.bin";
            drawing.files.insert(path.into(), part.clone());
            let ty = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
            drawing.types.insert(format!("/{path}"), ty.into());
            sheet.drawing_parts = Some(drawing.into());
        }
        book
    }

    #[test]
    fn a_chart_shared_by_sheets_is_rewritten_once_and_stays_shared() {
        let xml = format!(r#"<c:f xmlns:c="{C}">Old!A1</c:f>"#);
        let mut book = sheets_sharing(&xml, 30);
        let mut drawings = Rewriter::default();
        let calls = std::cell::Cell::new(0);
        for sheet in &mut book.sheets {
            drawings.sheet(sheet, |f| {
                calls.set(calls.get() + 1);
                f.replace("Old!", "New!")
            });
        }
        drawings.finish(&mut book);
        assert_eq!(calls.get(), 1);
        assert_eq!(book.drawing_change, DrawingChange::Rewritten);
        let part = |i: usize| {
            let drawing = book.sheets[i].drawing_parts.as_ref().unwrap();
            &drawing.files["xl/charts/chart1.bin"]
        };
        assert!(part(0).ends_with(b"New!A1</c:f>"));
        assert!((1..30).all(|i| Arc::ptr_eq(part(0), part(i))));
        assert_eq!(stored_bytes(&book), part(0).len());
    }

    #[test]
    fn pivot_charts_follow_the_sheet_of_their_table() {
        let after = |name: &str, new: Option<&str>, is_copy| {
            let xml = format!(
                r#"<c:chartSpace xmlns:c="{C}"><c:pivotSource><c:name>{name}</c:name><c:fmtId val="0"/></c:pivotSource></c:chartSpace>"#
            );
            let transform = |f: &str| match (f, new) {
                ("'My ''A'''!$A:$XFD", Some(new)) => format!("{new}!$A:$XFD"),
                ("'My ''A'''!$A:$XFD", None) => "#REF!".to_owned(),
                _ => f.to_owned(),
            };
            let new = rewrite_xml(&xml, is_copy, &transform)?;
            let name = new.split_once("<c:name>").map(|(_, rest)| rest);
            Some(name.map_or("", |n| n.split_once('<').unwrap().0).to_owned())
        };
        let (plain, quoted) = ("[a.xlsx]My 'A'!P", "'[a.xlsx]My ''A'''!P");
        let name = |text: &str| Some(text.to_owned());
        assert_eq!(after(plain, Some("B"), false), name("[a.xlsx]B!P"));
        assert_eq!(after(quoted, Some("'ب ج'"), false), name("'[a.xlsx]ب ج'!P"));
        assert_eq!(after("My 'A'!P", Some("B"), false), name("B!P"));
        assert_eq!(after(plain, None, false), name(""));
        assert_eq!(after("[a.xlsx]Other!P", None, false), None);
        assert_eq!(after(plain, Some("B"), true), None);
    }

    #[test]
    fn references_that_would_outgrow_a_file_stop_the_edit() {
        let xml = format!(r#"<c:f xmlns:c="{C}">Old!A1</c:f>"#);
        let mut book = sheets_sharing(&xml, 1);
        let mut drawings = Rewriter {
            bytes: MAX_STORED_BYTES - 1,
            ..Default::default()
        };
        drawings.sheet(&mut book.sheets[0], |f| f.replace("Old!", "New!"));
        drawings.finish(&mut book);
        assert_eq!(book.drawing_change, DrawingChange::TooLarge);
    }
}
