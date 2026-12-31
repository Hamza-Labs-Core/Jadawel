// SPDX-License-Identifier: MPL-2.0
//! Sparklines in OpenDocument files, in the form that LibreOffice has for them.
use super::{chosen, end_name, source, At, Blanks, Group, Kind, Style, KEYS};
use crate::{
    chart_parts::rgb,
    model::{format_cell_ref, Color, Sheet},
    parser::ods::{
        parse_ods_cell_address as cell_address, parse_ods_range_address as range_address,
    },
    write_ods::{escape, ods_sheet, EXTRA},
};
use roxmltree::Node;
use std::{collections::BTreeMap, fmt::Write};

const CALCEXT: &str = "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0";
const COLORS: [&str; 6] = [
    "color-high",
    "color-low",
    "color-first",
    "color-last",
    "color-negative",
    "color-markers",
];

/// The address of cells, such as `'Sales'.A1:'Sales'.C1`.
fn address(sheet: &Sheet, formula: &str) -> Option<String> {
    let (name, range) = source(formula)?;
    let name = ods_sheet(name.as_deref().unwrap_or(&sheet.name));
    let first = format_cell_ref(range.start_row, range.start_col);
    let last = format_cell_ref(range.end_row, range.end_col);
    Some(format!("{name}.{first}:{name}.{last}"))
}

/// Whether a chart has a source that such a file cannot name.
pub(crate) fn loses(sheet: &Sheet) -> bool {
    sheet.sparklines.iter().any(|group| {
        let mut sources = group.items.values().chain(&group.style.dates);
        sources.any(|source| address(sheet, source).is_none())
    })
}

/// The charts of a sheet.
pub(crate) fn write(out: &mut String, sheet: &Sheet) {
    let mut lost = 0;
    let mut groups = String::new();
    for (index, group) in sheet.sparklines.iter().enumerate() {
        let mut charts = String::new();
        for (&(row, col), formula) in &group.items {
            let Some(data) = address(sheet, formula) else {
                lost += 1;
                continue;
            };
            write!(
                charts,
                r#"<calcext:sparkline calcext:cell-address="{}.{}" calcext:data-range="{}"/>"#,
                escape(&ods_sheet(&sheet.name)),
                format_cell_ref(row, col),
                escape(&data)
            )
            .unwrap();
        }
        if charts.is_empty() {
            continue;
        }
        let s = &group.style;
        let kind = match s.kind {
            Kind::Line => "line",
            Kind::Column => "column",
            Kind::WinLoss => "stacked",
        };
        write!(
            groups,
            r#"<calcext:sparkline-group calcext:id="{{00000000-0000-4000-8000-{:012X}}}" calcext:type="{kind}" calcext:line-width="{}pt" calcext:date-axis="{}" calcext:display-empty-cells-as="{}" calcext:display-x-axis="{}" calcext:display-hidden="{}" calcext:min-axis-type="{}" calcext:max-axis-type="{}" calcext:right-to-left="{}""#,
            index + 1,
            s.weight,
            s.dates.is_some(),
            s.blanks.name(),
            s.shows_axis,
            s.shows_hidden,
            end_name(s.shared_min, s.min),
            end_name(s.shared_max, s.max),
            s.rtl
        )
        .unwrap();
        for (key, end) in [("manual-min", s.min), ("manual-max", s.max)] {
            if let Some(end) = end {
                write!(groups, r#" calcext:{key}="{end}""#).unwrap();
            }
        }
        for (key, on) in KEYS.iter().zip(s.markers) {
            write!(groups, r#" calcext:{key}="{on}""#).unwrap();
        }
        let own = [("color-series", s.series), ("color-axis", s.axis)];
        for (key, color) in own.into_iter().chain(COLORS.into_iter().zip(s.colors)) {
            write!(groups, r##" calcext:{key}="#{}""##, rgb(color)).unwrap();
        }
        // LibreOffice has no place for the dates.
        let dates = s.dates.as_deref();
        if let Some(dates) = dates.and_then(|dates| address(sheet, dates)) {
            write!(groups, r#" jadawel:date-range="{}""#, escape(&dates)).unwrap();
        }
        write!(
            groups,
            "><calcext:sparklines>{charts}</calcext:sparklines></calcext:sparkline-group>"
        )
        .unwrap();
    }
    if !groups.is_empty() {
        write!(
            out,
            "<calcext:sparkline-groups>{groups}</calcext:sparkline-groups>"
        )
        .unwrap();
    }
    tracing::debug!(
        groups = sheet.sparklines.len(),
        lost,
        "wrote the sparklines of an open document"
    );
}

/// `Sales!A1:C1`, as the rest of the program has it.
fn formula(address: &str) -> Option<String> {
    let (sheet, r) = range_address(address)?;
    let first = format_cell_ref(r.start_row, r.start_col);
    let last = format_cell_ref(r.end_row, r.end_col);
    Some(match sheet.is_empty() {
        true => format!("{first}:{last}"),
        false => format!("'{}'!{first}:{last}", sheet.replace('\'', "''")),
    })
}

/// The charts of a `table:table`.
pub(crate) fn read(table: Node<'_, '_>) -> Vec<Group> {
    let named = |n: &Node<'_, '_>, name: &str| n.has_tag_name((CALCEXT, name));
    let lists = table
        .children()
        .filter(|n| named(n, "sparkline-groups"))
        .flat_map(|n| n.children())
        .filter(|n| named(n, "sparkline-group"));
    let mut groups = Vec::new();
    for n in lists {
        let value = |key: &str| n.attribute((CALCEXT, key));
        let flag = |key: &str| matches!(value(key), Some("1" | "true"));
        let color = |key: &str| Color::from_hex(value(key)?);
        let base = Style::default();
        let weight = value("line-width").map(|v| v.trim_end_matches("pt").trim());
        let style = Style {
            kind: match value("type") {
                Some("column") => Kind::Column,
                Some("stacked") => Kind::WinLoss,
                _ => Kind::Line,
            },
            weight: weight
                .and_then(|v| v.parse().ok())
                .filter(|w| (0.1..=20.).contains(w))
                .unwrap_or(base.weight),
            rtl: flag("right-to-left"),
            shared_min: value("min-axis-type") == Some("group"),
            shared_max: value("max-axis-type") == Some("group"),
            min: chosen(value("min-axis-type"), value("manual-min")),
            max: chosen(value("max-axis-type"), value("manual-max")),
            blanks: Blanks::read(value("display-empty-cells-as")),
            shows_hidden: flag("display-hidden"),
            shows_axis: flag("display-x-axis"),
            axis: color("color-axis").unwrap_or(base.axis),
            dates: n
                .attribute((EXTRA, "date-range"))
                .filter(|_| flag("date-axis"))
                .and_then(formula),
            series: color("color-series").unwrap_or(base.series),
            markers: KEYS.map(flag),
            colors: std::array::from_fn(|i| color(COLORS[i]).unwrap_or(base.colors[i])),
        };
        let items: BTreeMap<At, String> = n
            .children()
            .filter(|n| named(n, "sparklines"))
            .flat_map(|n| n.children())
            .filter(|n| named(n, "sparkline"))
            .filter_map(|n| {
                let (_, at) = cell_address(n.attribute((CALCEXT, "cell-address"))?)?;
                Some((at, formula(n.attribute((CALCEXT, "data-range"))?)?))
            })
            .collect();
        if !items.is_empty() {
            groups.push(Group { style, items });
        }
    }
    groups
}
