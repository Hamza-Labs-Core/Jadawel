// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::{
    keep::{child, elements},
    model::{PivotOrigin, PivotSummary},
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
    let mut measures = vec![];
    for n in elements(child(root, "dataFields")?) {
        let op = n.attribute("subtotal").unwrap_or("sum");
        if !matches!(
            op,
            "countNums" | "count" | "average" | "sum" | "min" | "max"
        ) || n.attribute("showDataAs").is_some_and(|v| v != "normal")
        {
            return None;
        }
        measures.push((
            field(n.attribute("fld")?)?,
            op.to_owned(),
            n.attribute("name").unwrap_or(op).to_owned(),
        ));
    }
    if measures.is_empty() {
        return None;
    }
    let mut filters = BTreeMap::new();
    let fields = elements(child(root, "pivotFields")?).collect::<Vec<_>>();
    let cached = elements(child(cache, "cacheFields")?).collect::<Vec<_>>();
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
            let n = values.get(x.parse::<usize>().ok()?)?;
            let v = n.attribute("v").unwrap_or_default();
            selected.push(match n.tag_name().name() {
                "b" => CellValue::Bool(is_xml_true(Some(v))).to_plain_string(),
                "n" => CellValue::Number(v.parse().ok()?).to_plain_string(),
                _ => from_file(v).into_owned(),
            });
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
    })
}
