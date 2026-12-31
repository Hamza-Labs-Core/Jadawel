// SPDX-License-Identifier: MPL-2.0
//! Patch linked parts in place. Leave the package relationships, extension lists,
//! cache IDs and unedited pivot tables with the original file.
use super::{child, elements, escape, Document, Edits, Plan};
use crate::keep::is_on;
use crate::model::{format_cell_ref, PivotSummary};
use crate::pivot_show::{
    arranged, extension, item_value, items_of, measure_in, mode_in, newer_in, PivotMeasure,
};
use crate::CellValue;
use roxmltree::Node;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

pub(super) fn update(plan: &mut Plan<'_>) -> Option<()> {
    let wb = plan.wb;
    for p in wb.sheets.iter().flat_map(|s| s.summaries.values()) {
        let Some(origin) = p.origin.as_ref().filter(|o| o.dirty) else {
            continue;
        };
        let table = origin.table.to_ascii_lowercase();
        let cache = origin.cache.to_ascii_lowercase();
        let original = plan
            .edited
            .get(&table)
            .cloned()
            .or_else(|| plan.archive.text(&table))?;
        let cache_xml = plan
            .edited
            .get(&cache)
            .cloned()
            .or_else(|| plan.archive.text(&cache))?;
        let source = wb.sheets.iter().find(|s| s.name == p.source)?;
        let (new_table, new_cache) = patch(p, source, &original, &cache_xml, wb.date_1904)?;
        if let Some(records) = plan
            .archive
            .links(&cache)
            .into_iter()
            .find(|l| l.is("pivotCacheRecords"))
            .and_then(|l| l.lower())
        {
            let xml = plan.archive.text(&records)?;
            let updated = refresh_records(&xml, source, p.range)?;
            plan.edited.insert(records, updated);
        }
        plan.edited.insert(table, new_table);
        plan.edited.insert(cache, new_cache);
    }
    Some(())
}

fn patch(
    p: &PivotSummary,
    source: &crate::Sheet,
    xml: &str,
    cache: &str,
    date_1904: bool,
) -> Option<(String, String)> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let cd = Document::parse(cache).ok()?;
    let definition = cd.root_element();
    let mut changes = Edits::new(xml);
    let mut cache_edits = Edits::new(cache);
    cache_edits.attribute(definition, "refreshOnLoad", Some("1"));
    cache_edits.attribute(
        definition,
        "recordCount",
        Some(&(p.range.end_row - p.range.start_row).to_string()),
    );
    let a = p.output;
    let rect = format!(
        "{}:{}",
        format_cell_ref(a.start_row, a.start_col),
        format_cell_ref(a.end_row, a.end_col)
    );
    let location = child(root, "location")?;
    changes.attribute(location, "ref", Some(&rect));
    // The results have one row and one column with titles.
    for name in ["firstHeaderRow", "firstDataRow", "firstDataCol"] {
        changes.attribute(location, name, Some("1"));
    }
    let fields = child(root, "pivotFields")?;
    let cached = elements(child(definition, "cacheFields")?).collect::<Vec<_>>();
    let mut pages = vec![];
    // Where the items are that values are compared with, in the list of their field.
    let mut places: HashMap<u32, Vec<String>> = HashMap::new();
    for (i, node) in elements(fields).enumerate() {
        let c = p.range.start_col + i as u32;
        let axis = if p.rows.contains(&c) {
            Some("axisRow")
        } else if p.columns.contains(&c) {
            Some("axisCol")
        } else if p.filters.contains_key(&c) {
            pages.push(i);
            Some("axisPage")
        } else {
            None
        };
        changes.attribute(node, "axis", axis);
        changes.attribute(
            node,
            "dataField",
            p.measures.iter().any(|m| m.field == c).then_some("1"),
        );
        let selected = p.filters.get(&c);
        let compared = items_of(&p.measures, c);
        let show_all = |changes: &mut Edits<'_>| {
            for item in child(node, "items").into_iter().flat_map(elements) {
                changes.attribute(item, "h", None);
            }
        };
        if selected.is_some() {
            changes.attribute(node, "multipleItemSelectionAllowed", Some("1"));
        } else if compared.is_empty() && p.order_of(c).is_empty() {
            show_all(&mut changes);
            continue;
        }
        let field = *cached.get(i)?;
        let shared = child(field, "sharedItems");
        let mut values = shared
            .into_iter()
            .flat_map(elements)
            .map(|item| item_value(item, date_1904))
            .collect::<Vec<_>>();
        if selected.is_none() {
            // The list of the file is good if it has them all.
            let listed = child(node, "items").into_iter().flat_map(elements);
            let listed = listed.map(|item| {
                let at = item.attribute("x")?.parse::<usize>().ok()?;
                values.get(at).map(CellValue::to_plain_string)
            });
            // Totals in the list are no items, and nothing is compared with them.
            let listed: Vec<Option<String>> = listed.collect();
            let is_whole = {
                let names = listed.iter().flatten().map(String::as_str);
                let names: HashSet<&str> = names.collect();
                let has = |r: u32| {
                    let v = source
                        .get_cell(r, c)
                        .map(|cell| cell.value.to_plain_string());
                    names.contains(v.unwrap_or_default().as_str())
                };
                let is_there = |name: &&str| !name.is_empty() && names.contains(*name);
                // An order that somebody made says where new items go: behind the others.
                // One that was new and left again has its place there too.
                let order = p.order_of(c);
                let mut order_names = order.iter().map(CellValue::to_plain_string);
                compared.iter().all(is_there)
                    && order_names.all(|name| names.contains(name.as_str()))
                    && (order.is_empty() || (p.range.start_row + 1..=p.range.end_row).all(has))
            };
            if is_whole {
                show_all(&mut changes);
                let listed = listed.into_iter().map(Option::unwrap_or_default);
                places.insert(c, listed.collect());
                continue;
            }
        }
        let selected = selected.map_or(&[][..], Vec::as_slice);
        let known = values.iter().map(CellValue::to_plain_string);
        let mut known = known.collect::<HashSet<_>>();
        let mut extra = String::new();
        for r in p.range.start_row + 1..=p.range.end_row {
            let v = source
                .get_cell(r, c)
                .map_or(&CellValue::Empty, |cell| &cell.value);
            let text = v.to_plain_string();
            if !known.insert(text) {
                continue;
            }
            push_value(&mut extra, v)?;
            values.push(v.clone());
        }
        // Items that left keep their places in an order that somebody made. They are before
        // the names below, which do not say what kind of value they are.
        for v in p.order_of(c) {
            if known.insert(v.to_plain_string()) {
                push_value(&mut extra, v)?;
                values.push(v.clone());
            }
        }
        // Values can be compared with an item that is gone.
        for name in compared {
            if known.insert(name.to_owned()) {
                let gone = CellValue::text(name);
                push_value(&mut extra, &gone)?;
                values.push(gone);
            }
        }
        let count = values.len().to_string();
        if let Some(list) = shared {
            cache_edits.attribute(list, "count", Some(&count));
            cache_edits.append(list, &extra);
        } else {
            let pos = elements(field).next().map(|n| n.range().start);
            let new = format!(r#"<sharedItems count="{count}">{extra}</sharedItems>"#);
            if let Some(at) = pos {
                cache_edits.replace(at..at, new);
            } else {
                cache_edits.append(field, &new);
            }
        }
        let selected = selected.iter().collect::<HashSet<_>>();
        let mut known_items: HashMap<usize, Node<'_, '_>> = HashMap::new();
        let mut totals = Vec::new();
        for item in child(node, "items").into_iter().flat_map(elements) {
            match item.attribute("x").and_then(|x| x.parse().ok()) {
                Some(x) => {
                    known_items.entry(x).or_insert(item);
                }
                None => totals.push(item),
            }
        }
        let mut items = format!(r#"<items count="{}">"#, values.len() + totals.len());
        let mut listed = Vec::with_capacity(values.len());
        for j in arranged(&values, p.order_of(c)) {
            let v = values[j].to_plain_string();
            let hides = !selected.is_empty() && !selected.contains(&v);
            if let Some(item) = known_items.get(&j) {
                // Its caption stays, and whether it is open.
                let mut own = Edits::new(xml);
                if is_on(item.attribute("h")) != hides {
                    own.attribute(*item, "h", hides.then_some("1"));
                }
                items.push_str(&own.finish_part(item.range()));
            } else {
                write!(items, r#"<item x="{j}" h="{}"/>"#, u8::from(hides)).ok()?;
            }
            listed.push(v);
        }
        for item in totals {
            items.push_str(&xml[item.range()]);
        }
        items.push_str("</items>");
        if let Some(old) = child(node, "items") {
            changes.replace(old.range(), items);
        } else {
            // Nobody has given these an order.
            changes.attribute(node, "sortType", Some("ascending"));
            if let Some(first) = elements(node).next() {
                let at = first.range().start;
                changes.replace(at..at, items);
            } else {
                changes.append(node, &items);
            }
        }
        places.insert(c, listed);
    }
    let mut layout = String::new();
    for (tag, axis, more) in [
        ("rowFields", &p.rows, false),
        ("colFields", &p.columns, p.measures.len() > 1),
    ] {
        let count = axis.len() + usize::from(more);
        if count == 0 {
            continue;
        }
        write!(layout, r#"<{tag} count="{count}">"#).ok()?;
        for c in axis {
            write!(layout, r#"<field x="{}"/>"#, c - p.range.start_col).ok()?;
        }
        if more {
            layout.push_str(r#"<field x="-2"/>"#);
        }
        write!(layout, "</{tag}>").ok()?;
    }
    if !pages.is_empty() {
        write!(layout, r#"<pageFields count="{}">"#, pages.len()).ok()?;
        for i in pages {
            write!(layout, r#"<pageField fld="{i}" hier="-1"/>"#).ok()?;
        }
        layout.push_str("</pageFields>");
    }
    write!(layout, r#"<dataFields count="{}">"#, p.measures.len()).ok()?;
    let old_nodes = child(root, "dataFields")
        .into_iter()
        .flat_map(elements)
        .collect::<Vec<_>>();
    let all_fields = elements(fields).collect::<Vec<_>>();
    let column = |raw: &str| p.range.start_col.checked_add(raw.parse().ok()?);
    let old_measures = old_nodes
        .iter()
        .map(|n| measure_in(*n, &all_fields, &cached, date_1904, column))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    // Each one knows which it was. To compare them again would find another after many edits.
    let mut used = HashSet::new();
    let from = p.measures.iter().map(|measure| {
        measure.source.filter(|at| {
            let old = old_measures.get(*at);
            old.is_some_and(|old| old.field == measure.field) && used.insert(*at)
        })
    });
    let from = from.collect::<Vec<_>>();
    // One that still says the same keeps the name that somebody gave it.
    let mut names = HashSet::new();
    let mut keeps_name = vec![false; p.measures.len()];
    for (index, measure) in p.measures.iter().enumerate() {
        let mode = |measure: &PivotMeasure| measure.show.as_ref().map(|show| show.mode);
        if let Some(old) = from[index].map(|at| &old_measures[at]) {
            if old.op == measure.op && mode(old) == mode(measure) {
                keeps_name[index] = true;
                names.insert(old.name.to_lowercase());
            }
        }
    }
    for (index, measure) in p.measures.iter().enumerate() {
        let fld = (measure.field - p.range.start_col).to_string();
        let op = &measure.op;
        let show = measure.show.as_ref();
        let place = show.and_then(|show| {
            let (c, name) = show.named_item()?;
            places.get(&c)?.iter().position(|own| own == name)
        });
        let base = show.and_then(|show| show.field);
        let base = base.map(|c| c - p.range.start_col);
        // Excel takes no two fields with one name.
        let mut name = measure.name.clone();
        let mut next = 2;
        while !keeps_name[index] && !names.insert(name.to_lowercase()) {
            name = format!("{} {next}", measure.name);
            next += 1;
        }
        if let Some(at) = from[index] {
            let name = (!keeps_name[index]).then_some(name.as_str());
            layout.push_str(&patched(xml, old_nodes[at], measure, name, (base, place)));
            continue;
        }
        let (attributes, inner) = show.map(|show| show.xml(base, place)).unwrap_or_default();
        write!(
            layout,
            r#"<dataField fld="{fld}" subtotal="{op}" name="{}"{attributes}"#,
            escape(&name)
        )
        .ok()?;
        match inner.is_empty() {
            true => layout.push_str("/>"),
            false => write!(layout, ">{inner}</dataField>").ok()?,
        }
    }
    layout.push_str("</dataFields>");
    for node in elements(root) {
        if matches!(
            node.tag_name().name(),
            "rowFields" | "colFields" | "rowItems" | "colItems" | "pageFields" | "dataFields"
        ) {
            changes.remove(node);
        }
    }
    let at = fields.range().end;
    changes.replace(at..at, layout);
    Some((changes.finish(), cache_edits.finish()))
}

/// The element of a measure with only the changes to it. It gets `name` if there is one.
/// `base` is the number of the field that its values are compared in, and `place` that of the
/// item.
fn patched(
    xml: &str,
    old: Node<'_, '_>,
    measure: &PivotMeasure,
    name: Option<&str>,
    (base, place): (Option<u32>, Option<usize>),
) -> String {
    let show = measure.show.as_ref();
    let mode = show.map(|show| show.mode);
    let before = mode_in(old);
    let is_same = before == Ok(mode);
    let mut node = Edits::new(xml);
    node.attribute(old, "subtotal", Some(&measure.op));
    if name.is_some() {
        node.attribute(old, "name", name);
    }
    if let Some(show) = show.filter(|show| show.mode.needs_field()) {
        let base = base.unwrap_or(0).to_string();
        node.attribute(old, "baseField", Some(&base));
        if show.mode.needs_item() || !is_same {
            node.attribute(old, "baseItem", Some(&show.item_number(place).to_string()));
        }
    }
    if is_same {
        return node.finish_part(old.range());
    }
    if mode.is_none_or(|mode| !mode.needs_field()) {
        node.attribute(old, "baseField", None);
        node.attribute(old, "baseItem", None);
    }
    let is_share = mode.is_some_and(|mode| mode.is_share());
    let was_share = matches!(before, Ok(Some(mode)) if mode.is_share());
    if is_share != was_share {
        // 0.00%
        node.attribute(old, "numFmtId", is_share.then_some("10"));
    }
    let older = mode.filter(|mode| !mode.is_newer());
    node.attribute(old, "showDataAs", older.map(|mode| mode.name()));
    let newer = mode.filter(|mode| mode.is_newer()).map(|mode| mode.name());
    let list = child(old, "extLst");
    let ext = newer_in(old);
    match (newer, list, ext) {
        (Some(name), Some(list), None) => node.append(list, &extension(name)),
        (Some(name), None, _) => {
            node.append(old, &format!("<extLst>{}</extLst>", extension(name)));
        }
        (Some(name), _, Some((_, field))) => node.attribute(field, "pivotShowAs", Some(name)),
        (None, Some(list), Some((ext, field))) => {
            let mut names = field.attributes().map(|a| a.name());
            let says_more =
                names.any(|name| name != "pivotShowAs") || elements(field).next().is_some();
            match says_more.then_some(field) {
                Some(field) => node.attribute(field, "pivotShowAs", None),
                // Other extensions stay.
                None if elements(list).count() > 1 => node.remove(ext),
                None => node.remove(list),
            }
        }
        (None, ..) => {}
    }
    node.finish_part(old.range())
}

fn push_value(xml: &mut String, v: &CellValue) -> Option<()> {
    match v {
        CellValue::Empty => xml.push_str("<m/>"),
        CellValue::Number(n) => write!(xml, r#"<n v="{n}"/>"#).ok()?,
        CellValue::Bool(b) => write!(xml, r#"<b v="{}"/>"#, u8::from(*b)).ok()?,
        CellValue::Error(e) => write!(xml, r#"<e v="{}"/>"#, crate::write::saved_error(*e)).ok()?,
        _ => write!(
            xml,
            r#"<s v="{}"/>"#,
            escape(&crate::xml_text::to_file(&v.to_plain_string()))
        )
        .ok()?,
    }
    Some(())
}

fn refresh_records(
    xml: &str,
    source: &crate::Sheet,
    a: crate::model::MergedRange,
) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let mut edits = Edits::new(xml);
    edits.attribute(root, "count", Some(&(a.end_row - a.start_row).to_string()));
    let mut rows = String::new();
    for r in a.start_row + 1..=a.end_row {
        rows.push_str("<r>");
        for c in a.start_col..=a.end_col {
            push_value(
                &mut rows,
                source
                    .get_cell(r, c)
                    .map_or(&CellValue::Empty, |cell| &cell.value),
            )?;
        }
        rows.push_str("</r>");
    }
    if let Some(first) = elements(root).next() {
        let at = first.range().start;
        edits.replace(at..at, rows);
        for node in elements(root).filter(|n| n.has_tag_name("r")) {
            edits.remove(node);
        }
    } else {
        edits.append(root, &rows);
    }
    Some(edits.finish())
}
