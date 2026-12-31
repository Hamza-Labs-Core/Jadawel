// SPDX-License-Identifier: MPL-2.0
//! Fields with a formula come and go in the cache of a pivot table and in every pivot table
//! that uses it. The others keep their numbers in all places that name them.
use super::{child, elements, escape, Document, Edits, Plan};
use crate::model::PivotSummary;
use crate::pivot_calc::CALCULATED;
use crate::xml_text::to_file;
use crate::CalculatedField;
use std::collections::HashSet;
use std::fmt::Write;

const FIELD: &str =
    r#"<pivotField dragToRow="0" dragToCol="0" dragToPage="0" showAll="0" defaultSubtotal="0"/>"#;

/// What changes in the fields of a cache.
pub(super) struct Fit {
    /// The fields with a formula that the file has, and their numbers there.
    before: (Vec<CalculatedField>, Vec<usize>),
    gone: Vec<usize>,
    added: Vec<CalculatedField>,
}

fn is_same(a: &CalculatedField, b: &CalculatedField) -> bool {
    a.name.to_lowercase() == b.name.to_lowercase()
}

/// Compare the fields of the file with those of the report. Pivot tables that this program
/// does not write again get new fields here too.
pub(super) fn fit(
    plan: &mut Plan<'_>,
    pivot: &PivotSummary,
    cache: &str,
    xml: &str,
) -> Option<Fit> {
    let doc = Document::parse(xml).ok()?;
    let cached: Vec<_> = elements(child(doc.root_element(), "cacheFields")?).collect();
    let before = crate::parser::xlsx::pivots::calculated(&cached);
    let (fields, places) = &before;
    let has = |own: &CalculatedField| fields.iter().any(|field| is_same(own, field));
    let added: Vec<_> = pivot
        .calculated
        .iter()
        .filter(|own| !has(own))
        .cloned()
        .collect();
    let is_gone = |own: &CalculatedField| !pivot.calculated.iter().any(|new| is_same(own, new));
    let gone = fields.iter().zip(places).filter(|(own, _)| is_gone(own));
    let mut gone: Vec<usize> = gone.map(|(_, at)| *at).collect();
    if gone.is_empty() && added.is_empty() {
        return Some(Fit {
            before,
            gone,
            added,
        });
    }
    let sheets = plan.wb.sheets.iter();
    let origins = sheets.flat_map(|s| s.summaries.values()).filter_map(|own| {
        let origin = own.origin.as_ref().filter(|origin| origin.dirty)?;
        Some(origin.table.to_ascii_lowercase())
    });
    let written: HashSet<String> = origins.collect();
    let names: Vec<String> = plan.archive.names().map(str::to_ascii_lowercase).collect();
    let mut others = Vec::new();
    for name in names {
        let is_table = name.starts_with("xl/pivottables/") && !name.ends_with(".rels");
        if is_table && !written.contains(&name) {
            let links = plan.archive.links(&name);
            if links
                .iter()
                .filter_map(|l| l.lower())
                .any(|part| part == cache)
            {
                others.push(name);
            }
        }
    }
    if !others.is_empty() {
        // Nobody knows what else they say about it.
        gone.clear();
    }
    let fit = Fit {
        before,
        gone,
        added,
    };
    for name in others {
        let old = match plan.edited.get(&name) {
            Some(xml) => xml.clone(),
            None => plan.archive.text(&name)?,
        };
        let new = fit.table(&old)?;
        plan.edited.insert(name, new);
    }
    Some(fit)
}

impl Fit {
    /// The field of the model that had a number in the file.
    pub fn field_at(&self, number: usize, new: &[CalculatedField]) -> u32 {
        let (fields, places) = &self.before;
        let own = places.iter().position(|at| *at == number);
        let own = own.map(|at| &fields[at]);
        let at = own.and_then(|own| new.iter().position(|new| is_same(own, new)));
        at.map_or(u32::MAX, |at| CALCULATED + at as u32)
    }

    fn moved(&self, number: usize) -> usize {
        number - self.gone.iter().filter(|gone| **gone < number).count()
    }

    pub fn cache(&self, xml: &str, wanted: &[CalculatedField]) -> Option<String> {
        let doc = Document::parse(xml).ok()?;
        let list = child(doc.root_element(), "cacheFields")?;
        let mut edits = Edits::new(xml);
        let mut count = 0;
        for (at, node) in elements(list).enumerate() {
            if self.gone.contains(&at) {
                edits.remove(node);
                continue;
            }
            count += 1;
            let own = self.before.1.iter().position(|place| *place == at);
            if let Some(own) = own.map(|own| &self.before.0[own]) {
                let new = wanted.iter().find(|new| is_same(own, new));
                if let Some(new) = new.filter(|new| new.formula != own.formula) {
                    edits.attribute(node, "formula", Some(&to_file(&new.formula)));
                }
            }
            if let Some(group) = child(node, "fieldGroup") {
                for name in ["base", "par"] {
                    let old = group.attribute(name).and_then(|raw| raw.parse().ok());
                    if let Some(old) = old.filter(|old| self.moved(*old) != *old) {
                        edits.attribute(group, name, Some(&self.moved(old).to_string()));
                    }
                }
            }
        }
        let mut new = String::new();
        for own in &self.added {
            write!(
                new,
                r#"<cacheField name="{}" numFmtId="0" formula="{}" databaseField="0"/>"#,
                escape(&to_file(&own.name)),
                escape(&to_file(&own.formula))
            )
            .ok()?;
        }
        let count = (count + self.added.len()).to_string();
        edits.attribute(list, "count", Some(&count));
        edits.append(list, &new);
        Some(edits.finish())
    }

    /// The same fields in a pivot table. Its measures are written again anyway, so they keep
    /// the old numbers here.
    pub fn table(&self, xml: &str) -> Option<String> {
        if self.gone.is_empty() && self.added.is_empty() {
            return Some(xml.to_owned());
        }
        let doc = Document::parse(xml).ok()?;
        let root = doc.root_element();
        let list = child(root, "pivotFields")?;
        let mut edits = Edits::new(xml);
        let count = elements(list).count() - self.gone.len() + self.added.len();
        for (at, node) in elements(list).enumerate() {
            if self.gone.contains(&at) {
                edits.remove(node);
            }
        }
        edits.attribute(list, "count", Some(&count.to_string()));
        edits.append(list, &FIELD.repeat(self.added.len()));
        // Formats and filters name fields by their numbers.
        let mut removed = Vec::new();
        for node in root.descendants() {
            let name = match node.tag_name().name() {
                "reference" => "field",
                "filter" => "fld",
                _ => continue,
            };
            let old = node
                .attribute(name)
                .and_then(|raw| raw.parse::<usize>().ok());
            // The highest numbers stand for the values.
            let Some(old) = old.filter(|old| *old < 1 << 20) else {
                continue;
            };
            if self.gone.contains(&old) {
                let holds = ["format", "chartFormat", "conditionalFormat", "filter"];
                let mut all = node.ancestors();
                if let Some(whole) = all.find(|n| holds.contains(&n.tag_name().name())) {
                    if !removed.contains(&whole) {
                        removed.push(whole);
                    }
                }
            }
        }
        let mut lists = Vec::new();
        for node in &removed {
            edits.remove(*node);
            if let Some(list) = node.parent_element().filter(|list| !lists.contains(list)) {
                edits.attribute(list, "count", None);
                lists.push(list);
            }
        }
        for node in root.descendants() {
            let name = match node.tag_name().name() {
                "reference" => "field",
                "filter" => "fld",
                _ => continue,
            };
            if node.ancestors().any(|own| removed.contains(&own)) {
                continue;
            }
            let old = node
                .attribute(name)
                .and_then(|raw| raw.parse::<usize>().ok());
            let old = old.filter(|old| *old < 1 << 20 && self.moved(*old) != *old);
            if let Some(old) = old {
                edits.attribute(node, name, Some(&self.moved(old).to_string()));
            }
        }
        Some(edits.finish())
    }
}
