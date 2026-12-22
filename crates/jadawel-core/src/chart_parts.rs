// SPDX-License-Identifier: MPL-2.0
//! DrawingML parts for native spreadsheet charts.
use crate::{model::*, JadawelError, Result};
use std::fmt::Write;

const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const X: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";

fn escape(text: &str) -> String {
    text.chars()
        .filter(|&c| c >= ' ' || matches!(c, '\n' | '\t' | '\r'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn drawing(sheet: &Sheet, sid: usize) -> (String, String) {
    let mut xml =
        format!(r#"<xdr:wsDr xmlns:xdr="{X}" xmlns:a="{A}" xmlns:r="{R}" xmlns:c="{C}">"#);
    let mut rels = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (i, chart) in sheet.charts.iter().enumerate() {
        let id = i + 1;
        let a = chart.anchor.clone().clamped();
        xml.push_str("<xdr:twoCellAnchor>");
        for (tag, row, col) in [("from", a.from_row, a.from_col), ("to", a.to_row, a.to_col)] {
            write!(xml,"<xdr:{tag}><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:{tag}>").unwrap();
        }
        write!(xml,r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="Chart {id}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{C}"><c:chart r:id="rId{id}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:twoCellAnchor>"#).unwrap();
        write!(rels,r#"<Relationship Id="rId{id}" Type="{R}/chart" Target="../charts/chart{sid}_{id}.xml"/>"#).unwrap();
    }
    xml.push_str("</xdr:wsDr>");
    rels.push_str("</Relationships>");
    (xml, rels)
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
        let value = if numeric {
            series.cached_values[i].to_string()
        } else {
            escape(&series.cached_categories[i])
        };
        write!(body, r#"<c:pt idx="{i}"><c:v>{value}</c:v></c:pt>"#).unwrap();
    }
    body
}

fn reference(series: &ChartSeries, numeric: bool, format: &str) -> String {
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

fn original(xml: &str, chart: &ChartModel, stored: &ChartModel) -> Result<String> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| JadawelError::MalformedContent(e.to_string()))?;
    let mut edits = Vec::new();
    for (node, (series, prev)) in doc
        .descendants()
        .filter(|n| n.has_tag_name("ser"))
        .zip(chart.series.iter().zip(&stored.series))
    {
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
                series.cached_values != prev.cached_values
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

pub(crate) fn part(book: &Workbook, sheet: &Sheet, i: usize) -> Result<String> {
    let stored = &sheet.charts[i];
    let chart = stored.resolved(book, sheet);
    if let Some(raw) = sheet.chart_parts.get(i) {
        let original_chart = sheet
            .chart_baselines
            .get(i)
            .and_then(|e| e.as_deref())
            .unwrap_or(stored);
        return original(raw, &chart, original_chart);
    }
    let fmt = chart.number_format(book, sheet).unwrap_or("#,##0.##");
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
    write!(xml, "<c:plotArea><c:layout/><c:{tag}>{options}").unwrap();
    for (id, s) in chart.series.iter().enumerate() {
        write!(xml, r#"<c:ser><c:idx val="{id}"/><c:order val="{id}"/>"#).unwrap();
        if let Some(name) = &s.name {
            write!(xml, "<c:tx><c:v>{}</c:v></c:tx>", escape(name)).unwrap();
        }
        let rgb = |i, pie| {
            let c = crate::chart::series_color(i, pie);
            format!("{:02X}{:02X}{:02X}", c.r, c.g, c.b)
        };
        if chart.kind == ChartKind::Pie {
            for i in 0..s.cached_values.len() {
                write!(xml,r#"<c:dPt><c:idx val="{i}"/><c:spPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:ln></c:spPr></c:dPt>"#,rgb(i,true)).unwrap();
            }
        } else {
            let color = rgb(id, false);
            let fill = format!(r#"<a:solidFill><a:srgbClr val="{color}"/></a:solidFill>"#);
            if chart.kind == ChartKind::Line {
                write!(xml,r#"<c:spPr><a:ln w="21431">{fill}<a:round/></a:ln></c:spPr><c:marker><c:symbol val="circle"/><c:size val="5"/><c:spPr>{fill}<a:ln><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:ln></c:spPr></c:marker>"#).unwrap();
            } else if chart.kind == ChartKind::Area {
                write!(xml,r#"<c:spPr><a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="{color}"><a:alpha val="72000"/></a:srgbClr></a:gs><a:gs pos="100000"><a:srgbClr val="{color}"><a:alpha val="8000"/></a:srgbClr></a:gs></a:gsLst><a:lin ang="5400000" scaled="0"/></a:gradFill><a:ln w="21431">{fill}</a:ln></c:spPr>"#).unwrap();
            } else {
                write!(xml, "<c:spPr>{fill}</c:spPr>").unwrap();
            }
        }
        xml.push_str(&reference(s, false, fmt));
        xml.push_str(&reference(s, true, fmt));
        xml.push_str("</c:ser>");
        if xml.len() > 32 * 1024 * 1024 {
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
        write!(xml,r#"<c:catAx><c:axId val="1"/><c:scaling><c:orientation val="{dir}"/></c:scaling><c:axPos val="b"/><c:crossAx val="2"/></c:catAx><c:valAx><c:axId val="2"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:axPos val="{axis}"/><c:majorGridlines/><c:numFmt formatCode="{code}" sourceLinked="0"/><c:crossAx val="1"/><c:crosses val="autoZero"/></c:valAx>"#).unwrap();
    }
    xml.push_str("</c:plotArea>");
    if chart.show_legend {
        xml.push_str(r#"<c:legend><c:legendPos val="b"/></c:legend>"#);
    }
    xml.push_str("</c:chart></c:chartSpace>");
    Ok(xml)
}

/// Include series titles, nested references and additional series types
/// from imported chart parts that the native preview does not interpret.
pub(crate) fn rewrite(sheet: &mut Sheet, transform: impl Fn(&str) -> String) {
    for series in sheet.charts.iter_mut().flat_map(|c| &mut c.series) {
        for f in [&mut series.categories_formula, &mut series.values_formula]
            .into_iter()
            .flatten()
        {
            *f = transform(f);
        }
    }
    for raw in &mut sheet.chart_parts {
        let Ok(doc) = roxmltree::Document::parse(raw) else {
            continue;
        };
        let mut copy = String::new();
        let mut pos = 0;
        for node in doc.descendants().filter(|n| n.has_tag_name((C, "f"))) {
            let Some(text) = node.first_child().filter(|c| c.is_text()) else {
                continue;
            };
            let old = text.text().unwrap_or_default();
            let new = transform(old);
            if new == old {
                continue;
            }
            let span = text.range();
            copy.push_str(&raw[pos..span.start]);
            copy.push_str(&escape(&new));
            pos = span.end;
        }
        if pos > 0 {
            copy.push_str(&raw[pos..]);
            *raw = copy.into();
        }
    }
}
