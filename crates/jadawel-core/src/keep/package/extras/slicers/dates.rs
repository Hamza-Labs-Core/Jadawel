// SPDX-License-Identifier: MPL-2.0
//! What only timelines have: the days that are chosen, the filter with these days in each pivot
//! table, and the dates in the list of the numbers.
use super::{cache_number, numbers, tables, Choice, Parts, Target, X15};
use crate::hijri::gregorian_to_excel_serial;
use crate::keep::xml::{adopt, child, elements, escape, Edits};
use crate::model::{PivotSummary, Workbook};
use crate::slicer::Slicer;
use crate::timeline::{iso, iso_of_serial, periods, Dates, TimelineLevel};
use chrono::NaiveDate;
use roxmltree::{Document, Node};

/// Says that the last day counts from its first to its last second.
const WHOLE_DAYS: &str = "{0605FD5F-26C8-4aeb-8148-2DB25E43C511}";

const TABLE_ORDER: [&str; 17] = [
    "location",
    "pivotFields",
    "rowFields",
    "rowItems",
    "colFields",
    "colItems",
    "pageFields",
    "dataFields",
    "formats",
    "conditionalFormats",
    "chartFormats",
    "pivotHierarchies",
    "pivotTableStyleInfo",
    "filters",
    "rowHierarchiesUsage",
    "colHierarchiesUsage",
    "extLst",
];

pub(super) fn choice(
    wb: &Workbook,
    parts: &mut Parts<'_>,
    (slicer, dates): (&Slicer, &Dates),
    pivot: &PivotSummary,
    targets: &[Target],
) -> Option<Choice> {
    let first = targets.first()?;
    let place = (slicer.field - pivot.range.start_col) as usize;
    let (cache, mut xml) = numbers(parts, first)?;
    if let Some(new) = with_dates(&xml, place, wb.date_1904) {
        parts.put(&cache, new.clone());
        xml = new;
    }
    let number = cache_number(parts, &cache, &xml)?;
    let doc = Document::parse(&xml).ok()?;
    let field = elements(child(doc.root_element(), "cacheFields")?).nth(place)?;
    let field = field.attribute("name")?.to_owned();
    let days = dates.range.map(|(from, to)| {
        let serial = |day| gregorian_to_excel_serial(day, wb.date_1904);
        (serial(from), serial(to))
    });
    let mut filter = String::new();
    for (at, target) in targets.iter().enumerate() {
        let id = write_filter(parts, &target.table, (place, &field), days)?;
        if let (0, Some(id)) = (at, id) {
            filter = format!(
                r#" filterId="{id}" filterPivotName="{}" filterTabId="{}""#,
                escape(&target.name),
                target.sheet
            );
        }
    }
    let kind = if days.is_some() {
        "dateBetween"
    } else {
        "unknown"
    };
    let mut state = format!(
        r#"<state xmlns="{X15}" minimalRefreshVersion="6" lastRefreshVersion="6" pivotCacheId="{number}" filterType="{kind}"{filter}>"#
    );
    if let Some((from, to)) = dates.range {
        state.push_str(&span("selection", from, to));
    }
    let (from, to) = bounds(wb, pivot, slicer.field, dates)?;
    state.push_str(&span("bounds", from, to));
    state.push_str("</state>");
    let level = TimelineLevel::ALL
        .iter()
        .position(|own| *own == dates.level);
    let level = level.unwrap_or(2).to_string();
    Some(Choice {
        field,
        tables: tables(X15, targets),
        data: state,
        look: vec![("level", level.clone()), ("selectionLevel", level)],
    })
}

fn span(name: &str, from: NaiveDate, to: NaiveDate) -> String {
    format!(
        r#"<{name} startDate="{}" endDate="{}"/>"#,
        iso(from),
        iso(to)
    )
}

/// The whole years that a timeline shows, up to the first day after them.
fn bounds(
    wb: &Workbook,
    pivot: &PivotSummary,
    field: u32,
    dates: &Dates,
) -> Option<(NaiveDate, NaiveDate)> {
    let source = wb.sheets.iter().find(|s| s.name == pivot.source)?;
    let rows = pivot.range.start_row + 1..=pivot.range.end_row;
    let values = rows.filter_map(|r| source.get_cell(r, field).map(|cell| &cell.value));
    let years = periods(values, TimelineLevel::Years, wb.date_1904);
    let first = years.first().copied();
    let last = years.last().copied();
    // The dates can be gone.
    let (from, to) = match (first.zip(last), dates.range) {
        (Some(years), _) => years,
        (None, Some(days)) => days,
        (None, None) => {
            let day = NaiveDate::from_ymd_opt(2000, 1, 1)?;
            (day, day)
        }
    };
    let from = TimelineLevel::Years.first(from);
    Some((from, TimelineLevel::Years.last(to).succ_opt()?))
}

/// Give the pivot table a filter with these days for the field at `place`, or take the one that
/// a timeline had away. Returns the number of the filter. With days, the marks of single items
/// go, for the days say everything. Without them, the marks are what somebody chose.
pub(super) fn write_filter(
    parts: &mut Parts<'_>,
    table: &str,
    (place, name): (usize, &str),
    days: Option<(f64, f64)>,
) -> Option<Option<u32>> {
    let xml = parts.text(table)?;
    let doc = Document::parse(&xml).ok()?;
    let root = doc.root_element();
    let mut edits = Edits::new(&xml);
    if days.is_some() {
        let own = elements(child(root, "pivotFields")?).nth(place)?;
        for item in child(own, "items").into_iter().flat_map(elements) {
            edits.attribute(item, "h", None);
        }
    }
    let known = child(root, "filters");
    let field = place.to_string();
    let is_own = |node: &Node<'_, '_>| {
        let kind = node.attribute("type").unwrap_or_default();
        let is_other = ["caption", "value", "count", "percent", "sum"];
        node.attribute("fld") == Some(&*field) && !is_other.iter().any(|own| kind.starts_with(own))
    };
    let all: Vec<_> = known.into_iter().flat_map(elements).collect();
    let numbers = all.iter().filter_map(|node| node.attribute("id"));
    let numbers = numbers.filter_map(|id| id.parse::<u32>().ok());
    let id = numbers.max().unwrap_or(0).saturating_add(1);
    let others = all.iter().filter(|node| !is_own(node)).count();
    let new = days.map(|(from, to)| {
        format!(
            r#"<filter fld="{place}" type="dateBetween" evalOrder="-1" id="{id}" name="{}"><autoFilter ref="A1"><filterColumn colId="0"><customFilters and="1"><customFilter operator="greaterThanOrEqual" val="{from}"/><customFilter operator="lessThanOrEqual" val="{to}"/></customFilters></filterColumn></autoFilter><extLst><ext uri="{WHOLE_DAYS}" xmlns:x15="{X15}"><x15:pivotFilter useWholeDay="1"/></ext></extLst></filter>"#,
            escape(name)
        )
    });
    if let Some(known) = known {
        if others == 0 && new.is_none() {
            edits.remove(known);
        } else {
            for node in all.iter().filter(|node| is_own(node)) {
                edits.remove(*node);
            }
            let count = others + usize::from(new.is_some());
            edits.attribute(known, "count", Some(&count.to_string()));
            if let Some(new) = &new {
                edits.append(known, &adopt(new, known));
            }
        }
    }
    let mut whole = edits.finish();
    if let (None, Some(new)) = (known, &new) {
        let list = format!(r#"<filters count="1">{new}</filters>"#);
        whole = super::with_child(&whole, &TABLE_ORDER, "filters", &list)?;
    }
    parts.put(table, whole);
    Some(new.map(|_| id))
}

/// The definition of the numbers with dates instead of plain numbers in the list of a field, as
/// a timeline needs them. `None` if it has them, or something that is no date.
fn with_dates(xml: &str, place: usize, date_1904: bool) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let field = elements(child(doc.root_element(), "cacheFields")?).nth(place)?;
    let list = child(field, "sharedItems")?;
    let mut edits = Edits::new(xml);
    let mut days = Vec::new();
    let (mut any, mut has_blank) = (false, false);
    for item in elements(list) {
        let value = item.attribute("v").unwrap_or_default();
        match item.tag_name().name() {
            "d" => days.push(value.to_owned()),
            "m" => has_blank = true,
            "n" => {
                let text = iso_of_serial(value.parse().ok()?, date_1904)?;
                let new = format!(r#"<d v="{text}"/>"#);
                edits.replace(item.range(), adopt(&new, list));
                days.push(text);
                any = true;
            }
            _ => return None,
        }
    }
    let (first, last) = (days.iter().min()?, days.iter().max()?);
    if !any {
        return None;
    }
    for name in ["containsNumber", "containsInteger", "minValue", "maxValue"] {
        edits.attribute(list, name, None);
    }
    let blank = if has_blank { "1" } else { "0" };
    for (name, value) in [
        ("containsSemiMixedTypes", blank),
        ("containsNonDate", "0"),
        ("containsDate", "1"),
        ("containsString", "0"),
        ("containsBlank", blank),
        ("minDate", first.as_str()),
        ("maxDate", last.as_str()),
    ] {
        edits.attribute(list, name, Some(value));
    }
    if matches!(field.attribute("numFmtId"), None | Some("0")) {
        edits.attribute(field, "numFmtId", Some("14"));
    }
    Some(edits.finish())
}
