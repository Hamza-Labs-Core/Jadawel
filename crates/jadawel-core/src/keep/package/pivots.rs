// SPDX-License-Identifier: MPL-2.0
//! Patch linked parts in place. Leave the package relationships, extension lists,
//! cache IDs and unedited pivot tables with the original file.
mod calculated;

use super::{child, elements, escape, Document, Edits, Plan};
use crate::keep::is_on;
use crate::model::{format_cell_ref, PivotSummary, Workbook};
use crate::pivot_calc::CALCULATED;
use crate::pivot_show::{
    arranged, extension, item_value, items_of, key, measure_in, mode_in, name_attributes,
    name_extension, name_in, newer_in, BaseItem, Key, PivotMeasure,
};
use crate::CellValue;
use roxmltree::Node;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

pub(super) fn update(plan: &mut Plan<'_>) -> Option<()> {
    let wb = plan.wb;
    let mut fits = HashMap::new();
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
        // Those with one cache have the same calculated fields, so the first one changes it.
        let is_first = !fits.contains_key(&cache);
        if is_first {
            fits.insert(cache.clone(), calculated::fit(plan, p, &cache, &cache_xml)?);
        }
        let fit = fits.get(&cache)?;
        let cache_xml = match is_first {
            true => fit.cache(&cache_xml, &p.calculated)?,
            false => cache_xml,
        };
        let original = fit.table(&original)?;
        let (new_table, new_cache) = patch(p, source, &original, &cache_xml, (wb, fit))?;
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
    (wb, fit): (&Workbook, &calculated::Fit),
) -> Option<(String, String)> {
    let date_1904 = wb.date_1904;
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
    // Where the items are that values are compared with, in the list of their field. Totals in
    // the list are no items.
    let mut places: HashMap<u32, Vec<Option<Key>>> = HashMap::new();
    let width = (p.range.end_col - p.range.start_col + 1) as usize;
    let (made, made_places) = crate::parser::xlsx::pivots::calculated(&cached);
    // The number in the file for a field of the model, and the other way round.
    let number_of = |field: u32| match field.checked_sub(CALCULATED) {
        None => Some(field - p.range.start_col),
        Some(at) => {
            let name = p.calculated.get(at as usize)?.name.to_lowercase();
            let at = made
                .iter()
                .position(|own| own.name.to_lowercase() == name)?;
            Some(made_places[at] as u32)
        }
    };
    let shown: HashSet<u32> = p
        .measures
        .iter()
        .filter_map(|m| number_of(m.field))
        .collect();
    for (i, node) in elements(fields).enumerate() {
        if i >= width {
            changes.attribute(node, "axis", None);
            let is_shown = shown.contains(&(i as u32));
            changes.attribute(node, "dataField", is_shown.then_some("1"));
            continue;
        }
        let c = p.range.start_col + i as u32;
        let is_sliced = p.is_sliced(c, wb);
        let axis = if p.rows.contains(&c) {
            Some("axisRow")
        } else if p.columns.contains(&c) {
            Some("axisCol")
        } else if p.filters.has(c) && (!is_sliced || node.attribute("axis") == Some("axisPage")) {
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
        let selected = p.filters.get(c);
        let compared = items_of(&p.measures, c);
        let show_all = |changes: &mut Edits<'_>| {
            for item in child(node, "items").into_iter().flat_map(elements) {
                changes.attribute(item, "h", None);
            }
        };
        if selected.is_some() {
            changes.attribute(node, "multipleItemSelectionAllowed", Some("1"));
        } else if compared.is_empty() && p.order_of(c).is_empty() && !is_sliced {
            show_all(&mut changes);
            continue;
        }
        let field = *cached.get(i)?;
        let in_cell = |r: u32| {
            let cell = source.get_cell(r, c);
            cell.map_or(&CellValue::Empty, |cell| &cell.value)
        };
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
                values.get(at).map(key)
            });
            let listed: Vec<Option<Key>> = listed.collect();
            let is_whole = {
                let own: HashSet<&Key> = listed.iter().flatten().collect();
                let is_there = |item: &&BaseItem| item.found_in(own.iter().copied()).is_some();
                let has = |v: &CellValue| own.contains(&key(v));
                // An order that somebody made says where new items go: behind the others.
                // One that was new and left again has its place there too.
                let order = p.order_of(c);
                let mut rows = p.range.start_row + 1..=p.range.end_row;
                compared.iter().all(is_there)
                    && order.iter().all(has)
                    && ((order.is_empty() && !is_sliced) || rows.all(|r| has(in_cell(r))))
            };
            if is_whole {
                show_all(&mut changes);
                places.insert(c, listed);
                continue;
            }
        }
        let selected = selected.map_or(&[][..], Vec::as_slice);
        let mut known: HashSet<Key> = values.iter().map(key).collect();
        let mut extra = String::new();
        for r in p.range.start_row + 1..=p.range.end_row {
            let v = in_cell(r);
            if known.insert(key(v)) {
                push_value(&mut extra, v)?;
                values.push(v.clone());
            }
        }
        // Items that left keep their places in an order that somebody made. They are before
        // the names below, which do not say what kind of value they are.
        for v in p.order_of(c) {
            if known.insert(key(v)) {
                push_value(&mut extra, v)?;
                values.push(v.clone());
            }
        }
        // Values can be compared with an item that is gone.
        for item in compared {
            if item.found_in(known.iter()).is_none() {
                let gone = item.value()?;
                known.insert(key(&gone));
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
            let own_key = key(&values[j]);
            let hides = !selected.is_empty() && !selected.contains(&own_key.2);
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
            listed.push(Some(own_key));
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
        pages.sort_by_key(|i| {
            let field = p.range.start_col + *i as u32;
            p.filters.iter().position(|(own, _)| *own == field)
        });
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
    let column = |raw: &str| {
        let number = raw.parse::<usize>().ok()?;
        match number < width {
            true => Some(p.range.start_col + number as u32),
            false => Some(fit.field_at(number, &p.calculated)),
        }
    };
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
        let fld = number_of(measure.field)?.to_string();
        let op = &measure.op;
        let show = measure.show.as_ref();
        let place = show.and_then(|show| {
            let (c, item) = show.certain_item()?;
            item.place_in(places.get(&c)?.iter().map(Option::as_ref))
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
            layout.push_str(&patched(
                xml,
                (old_nodes[at], &fld),
                measure,
                name,
                (base, place),
            ));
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

/// The element of a measure with only the changes to it. `field` is the number of its own
/// field. It gets `name` if there is one.
/// `base` is the number of the field that its values are compared in, and `place` that of the
/// item, with its kind.
fn patched(
    xml: &str,
    (old, field): (Node<'_, '_>, &str),
    measure: &PivotMeasure,
    name: Option<&str>,
    (base, place): (Option<u32>, Option<(usize, u8)>),
) -> String {
    let show = measure.show.as_ref();
    let mode = show.map(|show| show.mode);
    let before = mode_in(old);
    let is_same = before == Ok(mode);
    let mut node = Edits::new(xml);
    if old.attribute("fld") != Some(field) {
        node.attribute(old, "fld", Some(field));
    }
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
    // Extensions to take away and to add. All others stay.
    let mut gone = Vec::new();
    let mut added = String::new();
    if !is_same {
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
        match (newer, newer_in(old)) {
            (Some(name), None) => added.push_str(&extension(name)),
            (Some(name), Some((_, field))) => node.attribute(field, "pivotShowAs", Some(name)),
            (None, Some((ext, field))) => {
                let mut names = field.attributes().map(|a| a.name());
                let says_more =
                    names.any(|name| name != "pivotShowAs") || elements(field).next().is_some();
                match says_more {
                    true => node.attribute(field, "pivotShowAs", None),
                    false => gone.push(ext),
                }
            }
            (None, None) => {}
        }
    }
    let open = show.and_then(|show| show.open_name()).zip(place);
    let open = open.map(|(name, place)| name_attributes(name, base.unwrap_or(0), place));
    match (open, name_in(old)) {
        (Some(open), Some((_, own))) => {
            for (name, value) in &open {
                node.attribute(own, name, Some(value));
            }
        }
        (Some(open), None) => added.push_str(&name_extension(&open)),
        (None, Some((ext, _))) => gone.push(ext),
        (None, None) => {}
    }
    match child(old, "extLst") {
        Some(list)
            if added.is_empty() && !gone.is_empty() && gone.len() == elements(list).count() =>
        {
            node.remove(list);
        }
        Some(list) => {
            for ext in gone {
                node.remove(ext);
            }
            node.append(list, &added);
        }
        None if added.is_empty() => {}
        None => node.append(old, &format!("<extLst>{added}</extLst>")),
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
