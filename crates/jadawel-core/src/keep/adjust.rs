// SPDX-License-Identifier: MPL-2.0
//! Bring the references in kept XML up to date after cells or sheets went elsewhere.
use std::ops::Range;

use roxmltree::{Document, Node};

use super::plan::Changed;
use super::steps::{area_name, read_areas, write_areas, Fate, Rule, Step, Track};
use super::xml::{child, elements, is_on, raw, Edits};
use super::R;
use crate::model::{parse_cell_ref, parse_range_ref};

/// What becomes of an element of a sheet.
#[derive(Default)]
pub(super) struct Outcome {
    /// Nothing of it is left.
    pub gone: bool,
    /// Something was left out because it would be wrong now.
    pub lost: bool,
    /// Changes to the XML of the sheet.
    pub edits: Vec<(Range<usize>, String)>,
}

impl Outcome {
    pub fn lost() -> Self {
        Self {
            gone: true,
            lost: true,
            edits: Vec::new(),
        }
    }

    fn of(gone: bool, lost: bool, edits: Edits<'_>) -> Self {
        Self {
            gone,
            lost,
            edits: if gone { Vec::new() } else { edits.into_list() },
        }
    }
}

/// Where a formula is written.
enum Written<'a, 'i> {
    Text(Node<'a, 'i>),
    Attribute(Node<'a, 'i>, &'static str),
}

/// The text of an element without other elements in it.
fn text(node: Node<'_, '_>) -> Option<String> {
    if elements(node).next().is_some() {
        return None;
    }
    let text: String = node.children().filter_map(|n| n.text()).collect();
    (!text.trim().is_empty()).then_some(text)
}

/// The formulas in a rule or in what it consists of.
fn formulas<'a, 'i>(node: Node<'a, 'i>) -> Vec<(Written<'a, 'i>, String)> {
    let mut found = Vec::new();
    for part in node.descendants().filter(|n| n.is_element()) {
        match part.tag_name().name() {
            "formula" | "formula1" | "formula2" | "f" => {
                if let Some(text) = text(part) {
                    found.push((Written::Text(part), text));
                }
            }
            // A limit of a colour scale may be a number or a cell.
            "cfvo" => {
                let value = part.attribute("val").unwrap_or_default();
                if !value.trim().is_empty() && value.trim().parse::<f64>().is_err() {
                    found.push((Written::Attribute(part, "val"), value.to_owned()));
                }
            }
            _ => {}
        }
    }
    found
}

/// A rule for the cells in its `sqref`, which is an attribute or an element.
fn rule(track: Track<'_>, node: Node<'_, '_>, edits: &mut Edits<'_>) -> Fate<()> {
    let list = child(node, "sqref");
    let written = match list {
        Some(list) => text(list),
        None => node.attribute("sqref").map(str::to_owned),
    };
    let Some(areas) = written.as_deref().and_then(read_areas) else {
        return Fate::Lost;
    };
    let (places, texts): (Vec<_>, Vec<_>) = formulas(node).into_iter().unzip();
    let old = Rule {
        areas,
        formulas: texts,
    };
    let new = match track.rule(old.clone()) {
        Fate::Stays(new) => new,
        Fate::Gone => return Fate::Gone,
        Fate::Lost => return Fate::Lost,
    };
    if new.areas != old.areas {
        if is_on(node.attribute("pivot")) {
            return Fate::Lost;
        }
        let areas = write_areas(&new.areas);
        match list {
            Some(list) => edits.text(list, &areas),
            None => edits.attribute(node, "sqref", Some(&areas)),
        }
    }
    for ((place, old), new) in places.iter().zip(&old.formulas).zip(&new.formulas) {
        if old != new {
            match place {
                Written::Text(node) => edits.text(*node, new),
                Written::Attribute(node, name) => edits.attribute(*node, name, Some(new)),
            }
        }
    }
    Fate::Stays(())
}

/// Go through the items of a list, each on its own, and leave out those without a place.
fn list<'a, 'i>(
    node: Node<'a, 'i>,
    mut item: impl FnMut(Node<'a, 'i>, &mut Edits<'a>) -> Fate<()>,
) -> Outcome {
    let mut edits = Edits::new(node.document().input_text());
    let (mut left, mut lost, mut all) = (0, false, 0);
    for part in elements(node) {
        all += 1;
        match item(part, &mut edits) {
            Fate::Stays(()) => left += 1,
            fate => {
                lost |= fate == Fate::Lost;
                edits.remove(part);
            }
        }
    }
    if left < all && node.has_attribute("count") {
        edits.attribute(node, "count", Some(&left.to_string()));
    }
    Outcome::of(left == 0, lost, edits)
}

fn cell_attribute(
    track: Track<'_>,
    node: Node<'_, '_>,
    name: &str,
    edits: &mut Edits<'_>,
) -> Fate<()> {
    let Some((row, col)) = node.attribute(name).and_then(parse_cell_ref) else {
        return Fate::Lost;
    };
    // What belongs to a cell in the middle of sorted rows has no clear place.
    let new = track.rule(Rule {
        areas: vec![crate::model::MergedRange::clamped(row, col, row, col)],
        formulas: Vec::new(),
    });
    match new {
        Fate::Stays(rule) => {
            edits.attribute(node, name, Some(&write_areas(&rule.areas)));
            Fate::Stays(())
        }
        Fate::Gone => Fate::Gone,
        Fate::Lost => Fate::Lost,
    }
}

fn breaks(track: Track<'_>, node: Node<'_, '_>, is_row: bool) -> Outcome {
    let mut manual = 0;
    let mut outcome = list(node, |part, edits| {
        let number = |name| part.attribute(name).and_then(|v| v.parse::<u32>().ok());
        let Some(id) = number("id") else {
            return Fate::Lost;
        };
        let id = match track.page_break(id, is_row) {
            Fate::Stays(id) if id > 0 => id,
            Fate::Lost => return Fate::Lost,
            _ => return Fate::Gone,
        };
        // How far the break goes across the sheet.
        if let (Some(min), Some(max)) = (number("min"), number("max")) {
            let across = match is_row {
                true => crate::model::MergedRange::clamped(0, min, u32::MAX, max),
                false => crate::model::MergedRange::clamped(min, 0, max, u32::MAX),
            };
            let Some(new) = track.across(across) else {
                return Fate::Gone;
            };
            let (first, last) = match is_row {
                true => (new.start_col, new.end_col),
                false => (new.start_row, new.end_row),
            };
            if (first, last) != (min, max) && new != across {
                edits.attribute(part, "min", Some(&first.to_string()));
                edits.attribute(part, "max", Some(&last.to_string()));
            }
        }
        edits.attribute(part, "id", Some(&id.to_string()));
        manual += u32::from(is_on(part.attribute("man")));
        Fate::Stays(())
    });
    if !outcome.gone && node.has_attribute("manualBreakCount") {
        let mut edits = Edits::new(node.document().input_text());
        edits.attribute(node, "manualBreakCount", Some(&manual.to_string()));
        outcome.edits.extend(edits.into_list());
    }
    outcome
}

fn sparklines(track: Track<'_>, groups: Node<'_, '_>) -> Outcome {
    let mut lost = false;
    let mut outcome = list(groups, |group, edits| {
        let mut left = 0;
        for part in elements(group) {
            match part.tag_name().name() {
                // The dates of the axis.
                "f" => {
                    let Some(old) = text(part) else {
                        continue;
                    };
                    match track.formula(&old) {
                        Some(new) if new == old => {}
                        Some(new) => edits.text(part, &new),
                        None => return Fate::Lost,
                    }
                }
                "sparklines" => {
                    for chart in elements(part) {
                        match rule(track, chart, edits) {
                            Fate::Stays(()) => left += 1,
                            fate => {
                                lost |= fate == Fate::Lost;
                                edits.remove(chart);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        match left {
            0 => Fate::Gone,
            _ => Fate::Stays(()),
        }
    });
    outcome.lost |= lost;
    outcome
}

/// Adjust an element of a sheet that points to cells, or an extension.
pub(super) fn element(track: Track<'_>, node: Node<'_, '_>) -> Outcome {
    match node.tag_name().name() {
        "conditionalFormatting" => {
            let mut edits = Edits::new(node.document().input_text());
            match rule(track, node, &mut edits) {
                Fate::Stays(()) => Outcome::of(false, false, edits),
                Fate::Gone => Outcome::of(true, false, edits),
                Fate::Lost => Outcome::lost(),
            }
        }
        "conditionalFormattings" | "dataValidations" | "protectedRanges" | "ignoredErrors" => {
            list(node, |part, edits| match part.tag_name().name() {
                "extLst" => Fate::Lost,
                _ => rule(track, part, edits),
            })
        }
        "sparklineGroups" => sparklines(track, node),
        "rowBreaks" => breaks(track, node, true),
        "colBreaks" => breaks(track, node, false),
        "cellWatches" => list(node, |part, edits| cell_attribute(track, part, "r", edits)),
        "scenarios" => {
            let mut edits = Edits::new(node.document().input_text());
            if node.has_attribute("sqref") {
                // The cells with the results, which go to a summary.
                if rule(track, node, &mut edits) != Fate::Stays(()) {
                    return Outcome::lost();
                }
            }
            let cells = node.descendants();
            for part in cells.filter(|n| n.tag_name().name() == "inputCells") {
                if cell_attribute(track, part, "r", &mut edits) != Fate::Stays(()) {
                    return Outcome::lost();
                }
            }
            Outcome::of(false, false, edits)
        }
        "ext" => {
            let mut parts = elements(node);
            match (parts.next(), parts.next()) {
                (Some(content), None) => element(track, content),
                _ => Outcome::lost(),
            }
        }
        _ => Outcome::lost(),
    }
}

/// The comments of a sheet, old or new ones. `None` if they cannot follow their cells.
pub(super) fn comments(track: Track<'_>, xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    for node in doc.root_element().descendants() {
        if !matches!(node.tag_name().name(), "comment" | "threadedComment") {
            continue;
        }
        let (row, col) = parse_cell_ref(node.attribute("ref")?)?;
        match track.cell(row, col) {
            Fate::Stays((row, col)) => {
                let name = crate::write::cell_ref_a1(row, col);
                edits.attribute(node, "ref", Some(&name));
            }
            Fate::Gone => edits.remove(node),
            Fate::Lost => return None,
        }
    }
    Some(edits.finish())
}

/// The old drawing of a sheet, if it has only the boxes of notes.
pub(super) fn notes(track: Track<'_>, xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    for data in doc.root_element().descendants() {
        if data.tag_name().name() != "ClientData" {
            continue;
        }
        if data.attribute("ObjectType") != Some("Note") {
            return None;
        }
        let number = |name: &str| {
            let node = child(data, name)?;
            Some((node, text(node)?.trim().parse::<u32>().ok()?))
        };
        let (row_node, row) = number("Row")?;
        let (col_node, col) = number("Column")?;
        let (new_row, new_col) = match track.cell(row, col) {
            Fate::Stays(place) => place,
            Fate::Gone => {
                edits.remove(data.parent_element()?);
                continue;
            }
            Fate::Lost => return None,
        };
        if (row, col) == (new_row, new_col) {
            continue;
        }
        edits.text(row_node, &new_row.to_string());
        edits.text(col_node, &new_col.to_string());
        // Columns and rows, each with a distance: left, top, right and bottom.
        if let Some((node, anchor)) = child(data, "Anchor").and_then(|n| Some((n, text(n)?))) {
            let numbers: Option<Vec<i64>> =
                anchor.split(',').map(|n| n.trim().parse().ok()).collect();
            let mut numbers = numbers.filter(|n| n.len() == 8)?;
            for (at, old, new) in [(0, col, new_col), (2, row, new_row)] {
                let distance = i64::from(new) - i64::from(old);
                let distance = distance.max(-numbers[at].min(numbers[at + 4]));
                numbers[at] += distance;
                numbers[at + 4] += distance;
            }
            let numbers: Vec<String> = numbers.iter().map(i64::to_string).collect();
            edits.text(node, &numbers.join(", "));
        }
    }
    Some(edits.finish())
}

/// A pivot table, which must still be in one piece.
pub(super) fn pivot_table(track: Track<'_>, xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let node = child(doc.root_element(), "location")?;
    let old = parse_range_ref(node.attribute("ref")?)?;
    let mut whole = old;
    // Its filters are above it, with an empty row in between.
    let filters = node.attribute("rowPageCount").and_then(|n| n.parse().ok());
    if let Some(filters) = filters.filter(|n: &u32| *n > 0) {
        whole.start_row = old.start_row.saturating_sub(filters.saturating_add(1));
    }
    let new = track.block(whole)?;
    let new = crate::model::MergedRange {
        start_row: new.start_row + (old.start_row - whole.start_row),
        ..new
    };
    let mut edits = Edits::new(xml);
    if new != old {
        edits.attribute(node, "ref", Some(&area_name(new)));
    }
    Some(edits.finish())
}

/// The cells that a pivot table counts. `None` if they are gone, or if something else in
/// here may point to a sheet that changed.
pub(super) fn pivot_source(
    steps: &[std::sync::Arc<Step>],
    changed: &Changed,
    xml: &str,
) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut edits = Edits::new(xml);
    let mut rest = Edits::new(xml);
    for node in doc.root_element().descendants() {
        if !matches!(node.tag_name().name(), "worksheetSource" | "rangeSet") {
            continue;
        }
        rest.remove(node);
        // Cells of another workbook, or a name.
        if node.has_attribute((R, "id")) || !node.has_attribute("ref") {
            if changed.in_text(raw(node)) {
                return None;
            }
            continue;
        }
        let home = node.attribute("sheet")?;
        let old = parse_range_ref(node.attribute("ref")?)?;
        let (name, new) = Track { steps, home }.range(old)?;
        if name != home {
            edits.attribute(node, "sheet", Some(&name));
        }
        if new != old {
            edits.attribute(node, "ref", Some(&area_name(new)));
        }
    }
    (!changed.in_text(&rest.finish())).then(|| edits.finish())
}
