// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    keep::{child, elements},
    model::{PivotOrigin, PivotSummary},
    pivot_show::{item_in, mode_in, BaseItem, FileItem, Frame, PivotMeasure, PivotShow, Side},
};
use std::collections::BTreeMap;

pub(super) fn read(
    zip: &mut SafeZip,
    path: &str,
    root: Node<'_, '_>,
    output: MergedRange,
    protected: MergedRange,
    limits: &SecurityLimits,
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
        cache,
        protected,
        dirty: false,
    };
    Ok(summary(root, doc.root_element(), output, origin))
}

fn summary(
    root: Node<'_, '_>,
    cache: Node<'_, '_>,
    output: MergedRange,
    origin: PivotOrigin,
) -> Option<PivotSummary> {
    let worksheet = child(child(cache, "cacheSource")?, "worksheetSource")?;
    let source = worksheet.attribute("sheet")?.to_owned();
    let range = parse_range_ref(worksheet.attribute("ref")?)?;
    let field = |raw: &str| {
        range
            .start_col
            .checked_add(raw.parse::<u32>().ok()?)
            .filter(|&c| c <= range.end_col)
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
    let cached = elements(child(cache, "cacheFields")?).collect::<Vec<_>>();
    let mut measures = vec![];
    for n in elements(child(root, "dataFields")?) {
        let op = n.attribute("subtotal").unwrap_or("sum");
        if !matches!(
            op,
            "countNums"
                | "count"
                | "average"
                | "sum"
                | "min"
                | "max"
                | "product"
                | "stdDev"
                | "stdDevp"
                | "var"
                | "varp"
        ) {
            return None;
        }
        let show = match mode_in(n) {
            Ok(None) => None,
            Ok(Some(mode)) => {
                let place = n.attribute("baseField").unwrap_or("0");
                let base = match mode.needs_field() {
                    true => Some(field(place)?),
                    false => None,
                };
                let item = match mode.needs_item() {
                    true => match item_in(n)? {
                        FileItem::None => Some(BaseItem::Previous),
                        FileItem::Item(item) => Some(item),
                        FileItem::At(at) => {
                            let index = place.parse::<usize>().ok()?;
                            let list = child(*fields.get(index)?, "items")?;
                            let item = elements(list).nth(at)?.attribute("x")?;
                            Some(BaseItem::Named(shared_text(*cached.get(index)?, item)?))
                        }
                    },
                    false => None,
                };
                Some(PivotShow {
                    mode,
                    field: base,
                    item,
                })
            }
            Err(()) => {
                tracing::debug!("a pivot table shows its values in a way that is not known");
                return None;
            }
        };
        measures.push(PivotMeasure {
            field: field(n.attribute("fld")?)?,
            op: op.to_owned(),
            name: n.attribute("name").unwrap_or(op).to_owned(),
            show,
        });
    }
    if measures.is_empty() {
        return None;
    }
    let mut order = BTreeMap::new();
    for (i, (own, cache)) in fields.iter().zip(&cached).enumerate() {
        if let Some(items) = order_in(*own, *cache) {
            order.insert(field(&i.to_string())?, items);
        }
    }
    let shows = |name: &str| root.attribute(name).is_none_or(|v| is_xml_true(Some(v)));
    // The one for the rows is the last column.
    let grand_totals = (shows("colGrandTotals"), shows("rowGrandTotals"));
    let frame = frame(root, (&rows, &columns), measures.len(), grand_totals);
    let mut filters = BTreeMap::new();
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
            selected.push(item_text(n)?);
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
    })
}

/// The items of a field in the order that somebody gave them. `None` if they are sorted from
/// the lowest to the highest, like those without any order.
fn order_in(field: Node<'_, '_>, cache: Node<'_, '_>) -> Option<Vec<String>> {
    // The items of a group have another list.
    if field.attribute("sortType") == Some("ascending") || child(cache, "fieldGroup").is_some() {
        return None;
    }
    let list = child(field, "items")?;
    let shared: Vec<_> = elements(child(cache, "sharedItems")?).collect();
    let named = |item: Node<'_, '_>| {
        let item = *shared.get(item.attribute("x")?.parse::<usize>().ok()?)?;
        if item.tag_name().name() != "d" {
            return item_text(item);
        }
        // A date is a number in the cells.
        let date = crate::hijri::parse_iso_datetime_to_serial(item.attribute("v")?, false)?;
        Some(CellValue::Number(date).to_plain_string())
    };
    // Totals are in the list too, and have no name.
    let items: Vec<String> = elements(list).filter_map(named).collect();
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

/// An item of a field as the cells of the source show it.
fn item_text(item: Node<'_, '_>) -> Option<String> {
    let v = item.attribute("v").unwrap_or_default();
    Some(match item.tag_name().name() {
        "b" => CellValue::Bool(is_xml_true(Some(v))).to_plain_string(),
        "n" => CellValue::Number(v.parse().ok()?).to_plain_string(),
        _ => from_file(v).into_owned(),
    })
}

/// The one with this number in the list of a field.
fn shared_text(field: Node<'_, '_>, number: &str) -> Option<String> {
    let mut items = elements(child(field, "sharedItems")?);
    let item = items.nth(number.parse().ok()?)?;
    // A date is a number in the cells.
    (item.tag_name().name() != "d").then(|| item_text(item))?
}
