// SPDX-License-Identifier: MPL-2.0
//! Patch linked parts in place. Leave the package relationships, extension lists,
//! cache IDs and unedited pivot tables with the original file.
use super::{child, elements, escape, Document, Edits, Plan};
use crate::model::{format_cell_ref, PivotSummary};
use crate::CellValue;
use std::collections::HashSet;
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
        let (new_table, new_cache) = patch(p, source, &original, &cache_xml)?;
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
    changes.attribute(child(root, "location")?, "ref", Some(&rect));
    let fields = child(root, "pivotFields")?;
    let cached = elements(child(definition, "cacheFields")?).collect::<Vec<_>>();
    let mut pages = vec![];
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
            p.measures.iter().any(|m| m.0 == c).then_some("1"),
        );
        let Some(selected) = p.filters.get(&c) else {
            if let Some(items) = child(node, "items") {
                for item in elements(items) {
                    changes.attribute(item, "h", None);
                }
            }
            continue;
        };
        changes.attribute(node, "multipleItemSelectionAllowed", Some("1"));
        let field = *cached.get(i)?;
        let shared = child(field, "sharedItems");
        let mut values = shared
            .into_iter()
            .flat_map(elements)
            .map(|item| {
                let v = item.attribute("v").unwrap_or_default();
                match item.tag_name().name() {
                    "b" => CellValue::Bool(crate::keep::is_on(Some(v))).to_plain_string(),
                    "n" => v
                        .parse()
                        .map_or_else(|_| v.to_owned(), |n| CellValue::Number(n).to_plain_string()),
                    _ => v.to_owned(),
                }
            })
            .collect::<Vec<_>>();
        let mut known = values.iter().cloned().collect::<HashSet<_>>();
        let mut extra = String::new();
        for r in p.range.start_row + 1..=p.range.end_row {
            let v = source
                .get_cell(r, c)
                .map_or(&CellValue::Empty, |cell| &cell.value);
            let text = v.to_plain_string();
            if !known.insert(text.clone()) {
                continue;
            }
            push_value(&mut extra, v)?;
            values.push(text);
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
        let mut items = format!(r#"<items count="{count}">"#);
        for (j, v) in values.iter().enumerate() {
            write!(
                items,
                r#"<item x="{j}" h="{}"/>"#,
                u8::from(!selected.is_empty() && !selected.contains(v))
            )
            .ok()?;
        }
        items.push_str("</items>");
        if let Some(old) = child(node, "items") {
            changes.replace(old.range(), items);
        } else if let Some(first) = elements(node).next() {
            let at = first.range().start;
            changes.replace(at..at, items);
        } else {
            changes.append(node, &items);
        }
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
    let old_measures = child(root, "dataFields")
        .into_iter()
        .flat_map(elements)
        .collect::<Vec<_>>();
    for (index, (c, op, name)) in p.measures.iter().enumerate() {
        let fld = (c - p.range.start_col).to_string();
        if let Some(&old) = old_measures
            .get(index)
            .filter(|n| n.attribute("fld") == Some(fld.as_str()))
        {
            let mut measure = Edits::new(xml);
            measure.attribute(old, "subtotal", Some(op));
            if old.attribute("subtotal").unwrap_or("sum") != op {
                measure.attribute(old, "name", Some(name));
            }
            layout.push_str(&measure.finish_part(old.range()));
        } else {
            write!(
                layout,
                r#"<dataField fld="{fld}" subtotal="{op}" name="{}"/>"#,
                escape(name)
            )
            .ok()?;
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
