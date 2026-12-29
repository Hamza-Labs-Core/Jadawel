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

/// Whether a rule says something about each cell alone. A color scale, for example, needs
/// all of them together.
fn is_for_each_cell(node: Node<'_, '_>) -> bool {
    const ALONE: [&str; 11] = [
        "expression",
        "cellIs",
        "containsText",
        "notContainsText",
        "beginsWith",
        "endsWith",
        "containsBlanks",
        "notContainsBlanks",
        "containsErrors",
        "notContainsErrors",
        "timePeriod",
    ];
    match node.tag_name().name() {
        "dataValidation" => true,
        "conditionalFormatting" => {
            let alone =
                |rule: Node<'_, '_>| rule.attribute("type").is_some_and(|t| ALONE.contains(&t));
            elements(node).all(|part| match part.tag_name().name() {
                "cfRule" => alone(part) && child(part, "extLst").is_none(),
                name => name == "sqref",
            })
        }
        _ => false,
    }
}

/// The namespace of `xr:uid`, which tells apart things that several people edit.
pub(super) const REVISION: &str = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";

/// An identifier for a part of a rule, the same one each time.
pub(crate) fn part_id(id: &str, part: usize) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let half = |half: u8| {
        let mut hasher = DefaultHasher::new();
        (id, part, half).hash(&mut hasher);
        hasher.finish()
    };
    let (a, b) = (half(0), half(1));
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}",
        a >> 32,
        (a >> 16) & 0xFFFF,
        a & 0xFFFF,
        b >> 48,
        b & 0xFFFF_FFFF_FFFF
    )
}

/// A rule for the cells in its `sqref`, which is an attribute or an element. The answer is
/// how many rules it has become.
fn rule(track: Track<'_>, node: Node<'_, '_>, edits: &mut Edits<'_>) -> Fate<usize> {
    let list = child(node, "sqref");
    let written = match list {
        Some(list) => text(list),
        None => node.attribute("sqref").map(str::to_owned),
    };
    let Some(areas) = written.as_deref().and_then(read_areas) else {
        return Fate::Lost;
    };
    let texts = formulas(node).into_iter().map(|(_, text)| text);
    let old = Rule {
        areas,
        formulas: texts.collect(),
    };
    let new = match is_for_each_cell(node) {
        true => track.parts(old.clone()),
        false => match track.rule(old.clone()) {
            Fate::Stays(new) => Fate::Stays(vec![new]),
            Fate::Gone => Fate::Gone,
            Fate::Lost => Fate::Lost,
        },
    };
    let new = match new {
        Fate::Stays(new) => new,
        Fate::Gone => return Fate::Gone,
        Fate::Lost => return Fate::Lost,
    };
    if is_on(node.attribute("pivot")) && !matches!(&new[..], [one] if one.areas == old.areas) {
        return Fate::Lost;
    }
    // Report this through the existing validation loss warning on save.
    if node.tag_name().name() == "dataValidation"
        && new.iter().any(|part| {
            part.formulas
                .iter()
                .zip(&old.formulas)
                .any(|(after, before)| after != before && crate::validation::is_long(after))
        })
    {
        tracing::debug!("adjusted validation formula exceeds the file limit");
        return Fate::Lost;
    }
    put(node, &old, &new, edits);
    Fate::Stays(new.len())
}

/// Take cells away from a rule. `Err` if it is not known what its formulas mean for the
/// others.
pub(super) fn take_away(
    node: Node<'_, '_>,
    cells: &[crate::model::MergedRange],
    edits: &mut Edits<'_>,
    movement: Option<Track<'_>>,
) -> Result<(), ()> {
    if is_on(node.attribute("pivot")) {
        return Ok(());
    }
    let written = match child(node, "sqref") {
        Some(list) => text(list),
        None => node.attribute("sqref").map(str::to_owned),
    };
    let areas = written.as_deref().and_then(read_areas).ok_or(())?;
    let mut left = areas.clone();
    for cells in cells {
        left = (left.iter())
            .flat_map(|area| super::steps::without(*area, *cells))
            .collect();
    }
    if left == areas {
        if let Some(track) = movement {
            // Keep the original block if one formula cannot describe every cell.
            let adjusted = element(track, node);
            if !adjusted.lost && !adjusted.gone {
                for (range, text) in adjusted.edits {
                    edits.replace(range, text);
                }
            }
        }
        return Ok(());
    }
    if left.is_empty() {
        edits.remove(node);
        return Ok(());
    }
    left.sort_by_key(|area| (area.start_row, area.start_col));
    let texts = formulas(node).into_iter().map(|(_, text)| text);
    let old = Rule {
        areas,
        formulas: texts.collect(),
    };
    let is_same = !old.formulas.iter().any(|f| super::steps::is_relative(f));
    let anchor = super::steps::anchor;
    let new = if is_same || anchor(&left) == anchor(&old.areas) && anchor(&left).is_some() {
        vec![Rule {
            areas: left,
            formulas: old.formulas.clone(),
        }]
    } else {
        // The formulas are written for the first cell. Now that is another one.
        let from = anchor(&old.areas).ok_or(())?;
        let parts = match anchor(&left) {
            Some(_) => vec![left],
            None if is_for_each_cell(node) => left.into_iter().map(|area| vec![area]).collect(),
            None => return Err(()),
        };
        let written = |areas: Vec<crate::model::MergedRange>| {
            let to = anchor(&areas).ok_or(())?;
            let formulas = old.formulas.iter();
            Ok(Rule {
                formulas: formulas
                    .map(|f| super::steps::relative(f, from, to))
                    .collect(),
                areas,
            })
        };
        parts.into_iter().map(written).collect::<Result<_, ()>>()?
    };
    put(node, &old, &new, edits);
    Ok(())
}

/// Write what a rule has become. If there are several, each gets its own element.
fn put(node: Node<'_, '_>, old: &Rule, new: &[Rule], edits: &mut Edits<'_>) {
    let list = child(node, "sqref");
    let places: Vec<_> = formulas(node).into_iter().map(|(place, _)| place).collect();
    let write = |new: &Rule, edits: &mut Edits<'_>| {
        if new.areas != old.areas {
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
    };
    if let [one] = new {
        write(one, edits);
        return;
    }
    let mut copies = String::new();
    for (index, part) in new.iter().enumerate() {
        let mut copy = Edits::new(node.document().input_text());
        write(part, &mut copy);
        let named = elements(node).filter(|n| index > 0 && n.has_attribute("id"));
        for (rule, id) in named.filter_map(|n| Some((n, n.attribute("id")?))) {
            copy.attribute(rule, "id", Some(&part_id(id, index)));
        }
        let named = node.descendants().filter(|n| index > 0 && n.is_element());
        for uid in named.filter_map(|n| n.attribute_node((REVISION, "uid"))) {
            copy.replace(uid.range_value(), part_id(uid.value(), index));
        }
        copies.push_str(&copy.finish_part(node.range()));
    }
    edits.replace(node.range(), copies);
}

/// Go through the items of a list, each on its own, and leave out those without a place.
/// `item` says how many there are now in place of one.
fn list<'a, 'i>(
    node: Node<'a, 'i>,
    mut item: impl FnMut(Node<'a, 'i>, &mut Edits<'a>) -> Fate<usize>,
) -> Outcome {
    let mut edits = Edits::new(node.document().input_text());
    let (mut left, mut lost, mut all) = (0, false, 0);
    for part in elements(node) {
        all += 1;
        match item(part, &mut edits) {
            Fate::Stays(count) => left += count,
            fate => {
                lost |= fate == Fate::Lost;
                edits.remove(part);
            }
        }
    }
    if left != all && node.has_attribute("count") {
        edits.attribute(node, "count", Some(&left.to_string()));
    }
    Outcome::of(left == 0, lost, edits)
}

fn cell_attribute(
    track: Track<'_>,
    node: Node<'_, '_>,
    name: &str,
    edits: &mut Edits<'_>,
) -> Fate<usize> {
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
            Fate::Stays(1)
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
        {
            let min = number("min").unwrap_or(0);
            let max = number("max").unwrap_or(0);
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
            if new != across {
                if first != min {
                    edits.attribute(part, "min", Some(&first.to_string()));
                }
                if last != max {
                    edits.attribute(part, "max", Some(&last.to_string()));
                }
            }
        }
        edits.attribute(part, "id", Some(&id.to_string()));
        manual += u32::from(is_on(part.attribute("man")));
        Fate::Stays(1)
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
                            Fate::Stays(count) => left += count,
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
            _ => Fate::Stays(1),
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
                Fate::Stays(_) => Outcome::of(false, false, edits),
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
                if !matches!(rule(track, node, &mut edits), Fate::Stays(_)) {
                    return Outcome::lost();
                }
            }
            let cells = node.descendants();
            for part in cells.filter(|n| n.tag_name().name() == "inputCells") {
                if !matches!(cell_attribute(track, part, "r", &mut edits), Fate::Stays(_)) {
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
        match track.note(row, col) {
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

pub(super) fn without_note_text(xml: &str) -> String {
    let Ok(doc) = Document::parse(xml) else {
        return xml.to_owned();
    };
    let mut edits = Edits::new(xml);
    for shape in doc.descendants().filter(|n| n.has_tag_name("shape")) {
        if child(shape, "ClientData").and_then(|data| data.attribute("ObjectType")) == Some("Note")
        {
            if let Some(text) = child(shape, "textbox") {
                edits.remove(text);
            }
        }
    }
    edits.finish()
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
        let (new_row, new_col) = match track.note(row, col) {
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
    let whole = pivot_area(node, old);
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

pub(crate) fn pivot_area(
    node: Node<'_, '_>,
    old: crate::model::MergedRange,
) -> crate::model::MergedRange {
    let mut whole = old;
    // Its filters are above it, with an empty row in between.
    let filters = node.attribute("rowPageCount").and_then(|n| n.parse().ok());
    if let Some(filters) = filters.filter(|n: &u32| *n > 0) {
        whole.start_row = old.start_row.saturating_sub(filters.saturating_add(1));
    }
    whole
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
        let (name, new) = Track {
            before: &[],
            steps,
            home,
        }
        .range(old)?;
        if name != home {
            edits.attribute(node, "sheet", Some(&name));
        }
        if new != old {
            edits.attribute(node, "ref", Some(&area_name(new)));
        }
    }
    (!changed.in_text(&rest.finish())).then(|| edits.finish())
}
