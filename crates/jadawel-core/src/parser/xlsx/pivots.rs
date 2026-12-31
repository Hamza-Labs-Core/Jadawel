// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    keep::{child, elements},
    model::{PivotOrigin, PivotSummary},
    pivot_calc::CALCULATED,
    pivot_show::{item_value, measure_in, Frame, Side},
    CalculatedField,
};
use std::collections::BTreeMap;

pub(super) fn read(
    zip: &mut SafeZip,
    path: &str,
    root: Node<'_, '_>,
    output: MergedRange,
    protected: MergedRange,
    limits: &SecurityLimits,
    date_1904: bool,
) -> Result<Option<PivotSummary>> {
    let links = load_part_rels(zip, path, limits)?;
    let Some(link) = links
        .values()
        .find(|rel| !rel.external && rel.rel_type.ends_with("/pivotCacheDefinition"))
    else {
        return Ok(None);
    };
    let dir = path.rsplit_once('/').map_or("", |p| p.0);
    let cache = resolve_ooxml_target(dir, &link.target)?;
    let Some(xml) = zip.read_utf8(&cache)? else {
        return Ok(None);
    };
    let doc = parse_xml_safe(&cache, &xml, limits)?;
    let origin = PivotOrigin {
        table: path.into(),
        name: root.attribute("name").unwrap_or_default().to_owned(),
        cache,
        protected,
        timelines: Vec::new(),
        dirty: false,
    };
    Ok(summary(root, doc.root_element(), output, origin, date_1904))
}

fn summary(
    root: Node<'_, '_>,
    cache: Node<'_, '_>,
    output: MergedRange,
    origin: PivotOrigin,
    date_1904: bool,
) -> Option<PivotSummary> {
    let worksheet = child(child(cache, "cacheSource")?, "worksheetSource")?;
    let source = worksheet.attribute("sheet")?.to_owned();
    let range = parse_range_ref(worksheet.attribute("ref")?)?;
    let cached = elements(child(cache, "cacheFields")?).collect::<Vec<_>>();
    let (calculated, places) = calculated(&cached);
    let field = |raw: &str| {
        let number = raw.parse::<u32>().ok()?;
        let column = range.start_col.checked_add(number)?;
        if column <= range.end_col {
            return Some(column);
        }
        let at = places.iter().position(|own| *own == number as usize)?;
        Some(CALCULATED + at as u32)
    };
    let axis = |tag: &str| {
        child(root, tag)
            .into_iter()
            .flat_map(elements)
            .filter_map(|n| n.attribute("x"))
            .filter(|&x| x != "-2")
            .map(field)
            .collect::<Option<Vec<_>>>()
    };
    let rows = axis("rowFields")?;
    let columns = axis("colFields")?;
    let fields = elements(child(root, "pivotFields")?).collect::<Vec<_>>();
    let mut measures = vec![];
    for (at, n) in elements(child(root, "dataFields")?).enumerate() {
        let mut measure = measure_in(n, &fields, &cached, date_1904, field)?;
        measure.source = Some(at);
        measures.push(measure);
    }
    if measures.is_empty() {
        return None;
    }
    let mut order = BTreeMap::new();
    let width = (range.end_col - range.start_col + 1) as usize;
    for (i, (own, cache)) in fields.iter().zip(&cached).enumerate().take(width) {
        if let Some(items) = order_in(*own, *cache, date_1904) {
            order.insert(field(&i.to_string())?, items);
        }
    }
    let shows = |name: &str| root.attribute(name).is_none_or(|v| is_xml_true(Some(v)));
    // The one for the rows is the last column.
    let grand_totals = (shows("colGrandTotals"), shows("rowGrandTotals"));
    let frame = frame(root, (&rows, &columns), measures.len(), grand_totals);
    let mut filters = crate::model::Filters::default();
    for page in child(root, "pageFields").into_iter().flat_map(elements) {
        filters.insert(field(page.attribute("fld")?)?, Vec::new());
    }
    let pages = child(root, "pageFields")
        .into_iter()
        .flat_map(elements)
        .filter_map(|p| {
            Some((
                p.attribute("fld")?.parse::<usize>().ok()?,
                p.attribute("item")?.parse::<usize>().ok()?,
            ))
        })
        .collect::<BTreeMap<_, _>>();
    for (i, p) in fields.into_iter().enumerate() {
        let Some(list) = child(p, "items") else {
            continue;
        };
        let hidden = elements(list).any(|n| is_xml_true(n.attribute("h")));
        if !hidden && !pages.contains_key(&i) {
            continue;
        }
        let values = elements(child(*cached.get(i)?, "sharedItems")?).collect::<Vec<_>>();
        let mut selected = vec![];
        for (j, item) in elements(list).enumerate() {
            if is_xml_true(item.attribute("h")) || pages.get(&i).is_some_and(|&k| k != j) {
                continue;
            }
            let Some(x) = item.attribute("x") else {
                continue;
            };
            let n = *values.get(x.parse::<usize>().ok()?)?;
            selected.push(item_value(n, date_1904).to_plain_string());
        }
        if selected.is_empty() {
            return None;
        }
        filters.insert(field(&i.to_string())?, selected);
    }
    Some(PivotSummary {
        source,
        range,
        output,
        origin: Some(origin),
        rows,
        columns,
        measures,
        filters,
        order,
        grand_totals,
        frame,
        calculated,
        slicers: Vec::new(),
    })
}

/// The fields of a cache that a formula makes, and the place of each.
pub(crate) fn calculated(cached: &[Node<'_, '_>]) -> (Vec<CalculatedField>, Vec<usize>) {
    let mut fields = Vec::new();
    let mut places = Vec::new();
    for (at, node) in cached.iter().enumerate() {
        let (Some(name), Some(formula)) = (node.attribute("name"), node.attribute("formula"))
        else {
            continue;
        };
        fields.push(CalculatedField {
            name: crate::xml_text::from_file(name).into_owned(),
            formula: crate::xml_text::from_file(formula).into_owned(),
        });
        places.push(at);
    }
    (fields, places)
}

/// The items of a field in the order that somebody gave them. `None` if they are sorted from
/// the lowest to the highest, like those without any order.
fn order_in(field: Node<'_, '_>, cache: Node<'_, '_>, date_1904: bool) -> Option<Vec<CellValue>> {
    // The items of a group have another list.
    if field.attribute("sortType") == Some("ascending") || child(cache, "fieldGroup").is_some() {
        return None;
    }
    let list = child(field, "items")?;
    let shared: Vec<_> = elements(child(cache, "sharedItems")?).collect();
    let named = |item: Node<'_, '_>| {
        let item = *shared.get(item.attribute("x")?.parse::<usize>().ok()?)?;
        Some(item_value(item, date_1904))
    };
    // Totals are in the list too, and have no name.
    let items: Vec<CellValue> = elements(list).filter_map(named).collect();
    (!items.is_empty()).then_some(items)
}

/// Where the titles and the totals of the results are. `None` if the kinds of values are below
/// each other, which this program does not do.
fn frame(
    root: Node<'_, '_>,
    (rows, columns): (&[u32], &[u32]),
    measures: usize,
    (last_row, last_col): (bool, bool),
) -> Option<Frame> {
    let place = child(root, "location")?;
    let titles = |name: &str| place.attribute(name)?.parse::<u32>().ok();
    let mut fields = child(root, "rowFields").into_iter().flat_map(elements);
    if measures > 1 && fields.any(|n| n.attribute("x") == Some("-2")) {
        return None;
    }
    let group = u32::try_from(measures).ok()?;
    // Without a field on a side, the totals are all there is.
    let has_last_row = last_row || rows.is_empty();
    let has_last_col = last_col || columns.is_empty();
    Some(Frame {
        rows: Side {
            titles: titles("firstDataRow")?,
            group: 1,
            totals: u32::from(has_last_row),
        },
        cols: Side {
            titles: titles("firstDataCol")?,
            group,
            totals: if has_last_col { group } else { 0 },
        },
    })
}
