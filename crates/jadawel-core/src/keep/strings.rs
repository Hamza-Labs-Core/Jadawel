// SPDX-License-Identifier: MPL-2.0
//! The shared strings of the file, with new ones added.
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use roxmltree::Node;

use super::plan::Plan;
use super::xml::{elements, raw, Edits};
use super::{address, MAIN};
use crate::model::CellValue;
use crate::parser::pieces::{self, Pieces};
use crate::security::SecurityLimits;
use crate::xml_text::from_file;

const PART: &str = "xl/sharedStrings.xml";

pub(super) struct Strings {
    /// The strings of the file, by the address of their `Arc`.
    kept: HashMap<usize, usize>,
    /// Plain strings by their text.
    plain: HashMap<String, usize>,
    /// Strings of the file that no cell has any more, last one first.
    free: Vec<usize>,
    count: usize,
    /// New strings by their place, as XML.
    added: HashMap<usize, String>,
    rebuilt: Vec<Rebuilt>,
    limits: Arc<SecurityLimits>,
    /// What the file calls a formula that fills the cells it needs.
    pub spills: usize,
}

/// A string of the rebuilt file.
struct Rebuilt {
    xml: String,
    /// The text, if it has a single format.
    text: Option<String>,
    /// Where it is in the saved file.
    place: Option<usize>,
}

impl Strings {
    /// `xml` has the strings of the file and `rebuilt` those of the new one.
    pub fn new(plan: &Plan<'_>, xml: Option<&str>, rebuilt: &str) -> Option<Self> {
        let limits = plan.wb.limits.clone();
        let mut strings = Self {
            kept: HashMap::new(),
            plain: HashMap::new(),
            free: Vec::new(),
            count: 0,
            added: HashMap::new(),
            spills: 1,
            rebuilt: Vec::new(),
            limits,
        };
        let new = strings.pieces(rebuilt)?;
        new.each(new.document().ok()?.root_element(), &mut |si| {
            strings.rebuilt.push(Rebuilt {
                xml: raw(si).to_owned(),
                text: elements(si)
                    .next()
                    .filter(|part| part.tag_name().name() == "t")
                    .map(|part| from_file(part.text().unwrap_or_default()).into_owned()),
                place: None,
            });
            Ok(())
        })
        .ok()?;
        let Some(xml) = xml else {
            return Some(strings);
        };
        let old = strings.pieces(xml)?;
        let see = &mut |item: Node<'_, '_>| {
            if !is_item(item) {
                return Ok(());
            }
            let index = strings.count;
            strings.count += 1;
            let mut parts = elements(item);
            if let (Some(text), None) = (parts.next(), parts.next()) {
                if text.tag_name().name() == "t" {
                    let text = from_file(text.text().unwrap_or_default()).into_owned();
                    strings.plain.entry(text).or_insert(index);
                }
            }
            Ok(())
        };
        old.each(old.document().ok()?.root_element(), see).ok()?;
        let values = plan.source.strings.iter().enumerate();
        strings.kept = values
            .filter_map(|(index, value)| Some((address(value)?, index)))
            .collect();
        let mut used = vec![false; strings.count];
        for (sheet, own) in plan.wb.sheets.iter().zip(&plan.sheets) {
            if let Some(kept) = own.kept.filter(|_| own.same_cells) {
                for &index in &kept.strings {
                    *used.get_mut(index)? = true;
                }
                continue;
            }
            for (_, cell) in sheet.cells.scan().filter(|(_, c)| c.formula.is_none()) {
                let index = address(&cell.value).and_then(|at| strings.kept.get(&at));
                let index = index.or_else(|| match &cell.value {
                    CellValue::Text(text) => strings.plain.get(&**text),
                    _ => None,
                });
                if let Some(&index) = index {
                    *used.get_mut(index)? = true;
                }
            }
        }
        strings.free = (0..strings.count).rev().filter(|&i| !used[i]).collect();
        let free = |index: &usize| !used[*index];
        strings.plain.retain(|_, index| !free(index));
        Some(strings)
    }

    fn pieces<'a>(&self, xml: &'a str) -> Option<Pieces<'a>> {
        Pieces::new(PART, xml, pieces::is_shared_string, &self.limits).ok()
    }

    /// The place of a string that has the number `index` in the rebuilt file, and that
    /// belongs to a cell with `value`.
    pub fn place(&mut self, index: usize, value: Option<&CellValue>) -> Option<usize> {
        let Rebuilt { xml, text, place } = self.rebuilt.get(index)?;
        // The header of a table may have another text than its cell.
        let same = match value {
            Some(CellValue::Text(value)) => text.as_deref() == Some(&**value),
            Some(CellValue::RichText(_)) => text.is_none(),
            _ => false,
        };
        if let Some(place) = value.filter(|_| same).and_then(address) {
            if let Some(&place) = self.kept.get(&place) {
                return Some(place);
            }
        }
        if let Some(place) = place {
            return Some(*place);
        }
        if let Some(&place) = text.as_ref().and_then(|text| self.plain.get(text)) {
            return Some(place);
        }
        // The text of a cell that is gone must not stay in the file, so its place is free.
        let place = self.free.pop().unwrap_or_else(|| {
            self.count += 1;
            self.count - 1
        });
        self.added.insert(place, xml.clone());
        self.rebuilt[index].place = Some(place);
        Some(place)
    }

    /// The new list, or `None` if it is still the one in `xml`. Strings that no cell uses
    /// go only if something was `edited`.
    pub fn finish(mut self, xml: Option<&str>, edited: bool) -> Option<Option<String>> {
        let Some(xml) = xml else {
            return Some((self.count > 0).then(|| {
                let items: String = (0..self.count)
                    .filter_map(|i| self.added.remove(&i))
                    .collect();
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="{MAIN}">{items}</sst>"#
                )
            }));
        };
        if !edited {
            return Some(None);
        }
        let pieces = self.pieces(xml)?;
        let doc = pieces.document().ok()?;
        let root = doc.root_element();
        let item = |si: String| super::xml::adopt(&si, root);
        let mut edits = Edits::new(pieces.text());
        let mut old = 0;
        let mut changed = false;
        let see = &mut |node: Node<'_, '_>, place| {
            if !is_item(node) {
                return Ok(());
            }
            let index = old;
            old += 1;
            if let Some(new) = self.added.remove(&index) {
                changed = true;
                edits.replace(place, item(new));
            } else if self.free.contains_sorted(index) && node.descendants().any(|n| n.is_text()) {
                changed = true;
                edits.replace(place, item("<si><t/></si>".into()));
            }
            Ok(())
        };
        pieces.each_with_place(root, see).ok()?;
        let new: String = (old..self.count)
            .filter_map(|i| self.added.remove(&i))
            .map(item)
            .collect();
        if !changed && new.is_empty() {
            return Some(None);
        }
        edits.append_in(pieces.origin(root.range()), &new);
        for name in ["count", "uniqueCount"] {
            if let Some(count) = root.attribute_node(name) {
                edits.replace(pieces.origin(count.range()), "");
            }
        }
        Some(Some(edits.finish()))
    }

    /// Move the cells of the rebuilt file to the strings of this one, and give them to `out`
    /// one after the other. The same cells always become the same.
    pub fn translate(
        &mut self,
        cells: &str,
        sheet: &crate::Sheet,
        special: Option<&super::Special>,
        out: &mut dyn FnMut(&str) -> Option<()>,
    ) -> Option<()> {
        let mut rest = cells;
        while let Some(at) = rest.find("<c r=\"") {
            let (before, cell) = rest.split_at(at);
            out(before)?;
            let tag = super::xml::tag_len(cell);
            let end = if cell[..tag].ends_with("/>") {
                tag
            } else {
                cell.find("</c>")? + 4
            };
            let (cell, after) = cell.split_at(end);
            rest = after;
            let name = &cell[6..6 + cell[6..].find('"')?];
            let place = crate::model::parse_cell_ref(name)?;
            let model = sheet.cells.look(&place);
            let model = model.as_deref();
            let extra = special.and_then(|list| list.get(&place));
            let extra = extra.filter(|e| model.is_some_and(|cell| e.fits(cell)));
            let mut cell = cell.to_owned();
            if let Some(range) = shared(&cell, tag) {
                if let Some(inline) = extra.and_then(|e| e.inline.as_ref()) {
                    cell = cell.replacen(" t=\"s\"", " t=\"inlineStr\"", 1);
                    let start = super::xml::tag_len(&cell);
                    cell = format!("{}{inline}</c>", &cell[..start]);
                } else {
                    let index = cell[range.clone()].parse().ok()?;
                    let place = self.place(index, model.map(|m| &m.value))?;
                    cell.replace_range(range, &place.to_string());
                }
            }
            if self.spills != 1 && model.is_some_and(|cell| cell.spill.is_some()) {
                let tag = super::xml::tag_len(&cell);
                let mark = format!(" cm=\"{}\"", self.spills);
                cell = cell[..tag].replacen(" cm=\"1\"", &mark, 1) + &cell[tag..];
            }
            if let Some(own) = model.and_then(|cell| cell.picture()) {
                cell.insert_str(6 + name.len() + 1, &format!(" vm=\"{}\"", own.index));
            }
            if let Some(extra) = extra {
                if let Some(table) = &extra.table {
                    let at = super::xml::tag_len(&cell);
                    if !cell[..at].ends_with("/>") {
                        cell.insert_str(at, table);
                    }
                }
                cell.insert_str(6 + name.len() + 1, &extra.attributes);
            }
            out(&cell)?;
        }
        out(rest)
    }
}

/// Where the number of a shared string is in a cell with a tag of this length.
fn shared(cell: &str, tag: usize) -> Option<Range<usize>> {
    cell[..tag].contains(" t=\"s\"").then_some(())?;
    let start = tag + "<v>".len();
    let end = start + cell.get(start..)?.find("</v>")?;
    Some(start..end)
}

/// Whether this is one of the strings that the reader counts.
fn is_item(node: Node<'_, '_>) -> bool {
    node.tag_name().name() == "si"
}

trait Sorted {
    fn contains_sorted(&self, index: usize) -> bool;
}
impl Sorted for Vec<usize> {
    /// The list goes from the last place to the first.
    fn contains_sorted(&self, index: usize) -> bool {
        self.binary_search_by(|other| index.cmp(other)).is_ok()
    }
}
