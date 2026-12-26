// SPDX-License-Identifier: MPL-2.0
//! The rules of a sheet as a save would write them now: for the cells where they are, and
//! without those that have no right place any more. There are two families of them: those for
//! formats, and those that say what may be typed.
//!
//! The rules are those of the opened file until somebody changes one. From then on the
//! sheet has a list of its own, which holds the rules of the file as well.
use std::borrow::Cow;
use std::sync::Arc;

use roxmltree::{Document, Node};

use super::steps::Track;
use super::xml::{child, declares, elements, raw, tag_len, tag_name, Edits};
use super::{adjust, priorities, steps, Kept, MAIN};
use crate::model::{MergedRange, Sheet, Workbook};

/// Which rules of a sheet are meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    /// Conditional formatting.
    Formats,
    /// What may be typed in cells.
    Entries,
}

impl Family {
    /// The element of a sheet that has them.
    fn name(self) -> &'static str {
        match self {
            Self::Formats => "conditionalFormatting",
            Self::Entries => "dataValidations",
        }
    }

    /// The element of an extension that has them.
    fn list(self) -> &'static str {
        match self {
            Self::Formats => "conditionalFormattings",
            Self::Entries => "dataValidations",
        }
    }

    /// The element that says for which cells it is.
    fn item(self) -> &'static str {
        match self {
            Self::Formats => "conditionalFormatting",
            Self::Entries => "dataValidation",
        }
    }

    /// The rules of a sheet since somebody changed one of them.
    pub fn own(self, sheet: &Sheet) -> Option<&Arc<OwnRules>> {
        match self {
            Self::Formats => sheet.rules.as_ref(),
            Self::Entries => sheet.entry_rules.as_ref(),
        }
    }

    pub fn has(self, node: Node<'_, '_>) -> bool {
        let name = node.tag_name().name();
        name == self.name() || (name == "ext" && child(node, self.list()).is_some())
    }
}

/// The rules of a sheet since somebody changed one of them.
#[derive(Debug, PartialEq)]
pub(crate) struct OwnRules {
    /// A sheet with nothing but the rules.
    xml: String,
    /// The name that the sheet had then.
    home: String,
    /// How many steps there were before.
    since: usize,
    /// The new name, for the rules of a copy: they may name the sheet that they come from.
    copied: Vec<Arc<steps::Step>>,
    /// Whether a rule had already been left out, because it had no right place any more.
    lost: bool,
}

impl OwnRules {
    /// Whether the next step has to stay apart from the last one before this.
    pub fn starts_at(&self, steps: usize) -> bool {
        self.since == steps
    }

    pub fn is_empty(&self) -> bool {
        let families = [Family::Formats, Family::Entries];
        !families
            .iter()
            .any(|family| self.xml.contains(family.name()))
    }

    pub fn len(&self) -> usize {
        self.xml.len()
    }
}

/// The rules in the older form, and the extensions with those in the newer one.
fn rules_in<'a, 'i>(root: Node<'a, 'i>, family: Family) -> impl Iterator<Item = Node<'a, 'i>> {
    let list = child(root, "extLst").into_iter().flat_map(elements);
    elements(root).chain(list).filter(move |n| family.has(*n))
}

/// The elements in one of [`rules_in`] that have cells of their own.
fn items<'a, 'i>(node: Node<'a, 'i>, family: Family) -> Vec<Node<'a, 'i>> {
    if node.tag_name().name() == family.item() {
        return vec![node];
    }
    let list = match node.tag_name().name() {
        "ext" => child(node, family.list()),
        _ => Some(node),
    };
    let items = list.into_iter().flat_map(elements);
    items
        .filter(|n| n.tag_name().name() == family.item())
        .collect()
}

/// The XML of a sheet without its cells, if there are formatting rules in it.
pub(crate) fn sheet_with_rules(wb: &Workbook, index: usize) -> Option<Cow<'_, str>> {
    sheet_with(wb, index, Family::Formats)
}

/// The same for either family.
pub(crate) fn sheet_with(wb: &Workbook, index: usize, family: Family) -> Option<Cow<'_, str>> {
    now(wb, index, family).map(|(xml, _)| xml)
}

/// Also says whether a rule was left out because it has no right place.
fn now(wb: &Workbook, index: usize, family: Family) -> Option<(Cow<'_, str>, bool)> {
    let sheet = wb.sheets.get(index)?;
    let own = family.own(sheet).map(|own| &**own);
    let (xml, track) = if let Some(own) = own {
        let track = Track {
            before: &own.copied,
            steps: wb.steps.get(own.since..)?,
            home: &own.home,
        };
        (&own.xml, Some(track))
    } else {
        let kept: &Kept = sheet.kept.as_deref()?;
        (&kept.shell, steps::track_of(wb, sheet))
    };
    if !xml.contains(family.name()) {
        return None;
    }
    let is_still = match (own, track) {
        (Some(_), track) => track.is_some_and(|track| track.is_empty()),
        (None, Some(track)) => track.is_empty() && !sheet.moved,
        (None, None) => wb.steps.is_empty() && !sheet.moved,
    };
    if is_still {
        return Some((Cow::Borrowed(xml), own.is_some_and(|own| own.lost)));
    }
    // Nobody knows the steps of a sheet that has another name.
    let track = track.filter(|track| track.name().as_deref() == Some(&*sheet.name));
    if track.is_none() && sheet.moved {
        return None;
    }
    let doc = Document::parse(xml).ok()?;
    let rules: Vec<_> = rules_in(doc.root_element(), family).collect();
    let mut edits = Vec::new();
    let mut lost = false;
    let mut gone = Vec::new();
    for node in &rules {
        match track {
            Some(track) => {
                let outcome = adjust::element(track, *node);
                lost |= outcome.lost;
                if outcome.gone {
                    gone.push(node.range().start);
                } else {
                    edits.extend(outcome.edits);
                }
            }
            // Other sheets may have changed since the copy was made.
            None if raw(*node).contains('!') => {
                lost = true;
                gone.push(node.range().start);
            }
            None => {}
        }
    }
    if lost && family == Family::Formats {
        // One rule can be in two places, which belong together.
        let linked = |node: &&Node<'_, '_>| {
            node.tag_name().name() == "ext"
                || node.descendants().any(|n| n.tag_name().name() == "id")
        };
        gone.extend(rules.iter().filter(linked).map(|n| n.range().start));
    }
    let lost = lost || own.is_some_and(|own| own.lost);
    let (gone, left): (Vec<_>, Vec<_>) = (rules.iter().map(|node| node.range()))
        .partition(|range: &std::ops::Range<usize>| gone.contains(&range.start));
    edits.retain(|(range, _): &(std::ops::Range<usize>, String)| {
        !gone
            .iter()
            .any(|g| g.start <= range.start && range.end <= g.end)
    });
    if own.is_some() && !edits.is_empty() {
        priorities::distinct(xml, &left, &mut edits);
    }
    let mut all = Edits::new(xml);
    for (range, with) in edits {
        all.replace(range, with);
    }
    for range in gone {
        all.replace(range, "");
    }
    Some((Cow::Owned(all.finish()), lost))
}

/// A sheet with nothing but these rules, which are nodes of `root`.
fn only_rules(root: Node<'_, '_>, family: Family) -> String {
    let xml = raw(root);
    let start = xml[..tag_len(xml)]
        .trim_end_matches('>')
        .trim_end_matches('/');
    let name = tag_name(&xml[1..]);
    let list = name.replace("worksheet", "extLst");
    let part = |is_new: bool| -> String {
        let nodes = rules_in(root, family).filter(|n| (n.tag_name().name() == "ext") == is_new);
        nodes.map(raw).collect()
    };
    let (old, new) = (part(false), part(true));
    let new = match new.is_empty() {
        true => new,
        false => format!("<{list}>{new}</{list}>"),
    };
    format!("{start}>{old}{new}</{name}>")
}

/// The rules of a sheet on their own, as they are now.
pub(crate) fn alone(wb: &Workbook, index: usize) -> String {
    alone_of(wb, index, Family::Formats)
}

/// The same for either family.
pub(crate) fn alone_of(wb: &Workbook, index: usize, family: Family) -> String {
    let alone = |xml: &str| {
        Some(only_rules(
            Document::parse(xml).ok()?.root_element(),
            family,
        ))
    };
    let rules = sheet_with(wb, index, family).and_then(|xml| alone(&xml));
    // The first rule has the names of the file too, whatever its prefixes are.
    let empty = || {
        let kept = wb.sheets.get(index)?.kept.as_deref()?;
        let doc = Document::parse(&kept.shell).ok()?;
        let root = raw(doc.root_element());
        let start = root[..tag_len(root)]
            .trim_end_matches('>')
            .trim_end_matches('/');
        Some(format!("{start}></{}>", tag_name(&root[1..])))
    };
    let blank = || format!(r#"<worksheet xmlns="{MAIN}"></worksheet>"#);
    rules.or_else(empty).unwrap_or_else(blank)
}

/// Whether a rule of the sheet was left out because it has no right place any more.
pub(crate) fn has_lost(wb: &Workbook, index: usize, family: Family) -> bool {
    if let Some((_, lost)) = now(wb, index, family) {
        return lost;
    }
    let sheet = &wb.sheets[index];
    match (family.own(sheet), family) {
        (Some(own), _) => own.lost || !own.is_empty(),
        (None, Family::Formats) => sheet.has_conditional_formats,
        (None, Family::Entries) => {
            let kept = sheet.kept.as_deref();
            kept.is_some_and(|kept| kept.shell.contains(family.name()))
        }
    }
}

/// Rules in the form of [`alone`] for a sheet that has this name now. `lost` says whether one
/// is missing.
fn own(wb: &Workbook, name: &str, xml: String, lost: bool) -> Arc<OwnRules> {
    Arc::new(OwnRules {
        xml,
        home: name.to_owned(),
        since: wb.steps.len(),
        copied: Vec::new(),
        lost,
    })
}

/// The rules that a sheet has of its own, for a copy of it that gets the name `new`.
pub(crate) fn for_copy(
    wb: &Workbook,
    index: usize,
    new: &str,
    family: Family,
) -> Option<Arc<OwnRules>> {
    let sheet = &wb.sheets[index];
    family.own(sheet)?;
    for_transfer(wb, index, new, family, wb.steps.len())
}

/// Rebase the copied rules on the destination workbook's edit history.
pub(crate) fn for_transfer(
    wb: &Workbook,
    index: usize,
    new: &str,
    family: Family,
    since: usize,
) -> Option<Arc<OwnRules>> {
    let sheet = wb.sheets.get(index)?;
    if family.own(sheet).is_none() {
        sheet_with(wb, index, family)?;
    }
    let name = steps::Step::Rename {
        old: sheet.name.clone(),
        new: new.to_owned(),
    };
    Some(Arc::new(OwnRules {
        xml: alone_of(wb, index, family),
        home: sheet.name.clone(),
        since,
        copied: vec![Arc::new(name)],
        lost: has_lost(wb, index, family),
    }))
}

/// Give a sheet these rules.
pub(crate) fn set(wb: &mut Workbook, index: usize, xml: String) {
    set_of(wb, index, xml, Family::Formats);
}

/// The same for either family.
pub(crate) fn set_of(wb: &mut Workbook, index: usize, xml: String, family: Family) {
    let lost = has_lost(wb, index, family);
    set_with_loss(wb, index, xml, family, lost);
}

/// A cut computes both sheets before recording the move. Carry forward only losses
/// from before that step, since the new rules already account for it.
pub(crate) fn set_with_loss(
    wb: &mut Workbook,
    index: usize,
    xml: String,
    family: Family,
    lost: bool,
) {
    let own = own(wb, &wb.sheets[index].name, xml, lost);
    let sheet = &mut wb.sheets[index];
    match family {
        Family::Formats => {
            sheet.has_conditional_formats = !own.is_empty();
            sheet.rules = Some(own);
        }
        Family::Entries => sheet.entry_rules = Some(own),
    }
}

/// What the rules of a sheet are read from. As long as it is the same, so are they.
#[derive(Debug)]
pub(crate) struct Basis {
    kept: Option<Arc<Kept>>,
    own: Option<Arc<OwnRules>>,
    steps: Vec<Arc<steps::Step>>,
    name: String,
    moved: bool,
}

impl Basis {
    pub fn of(wb: &Workbook, index: usize, family: Family) -> Option<Self> {
        let sheet = wb.sheets.get(index)?;
        Some(Self {
            kept: sheet.kept.clone(),
            own: family.own(sheet).cloned(),
            steps: wb.steps.clone(),
            name: sheet.name.clone(),
            moved: sheet.moved,
        })
    }

    pub fn is_same(&self, other: &Self) -> bool {
        fn same<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        let mut steps = self.steps.iter().zip(&other.steps);
        same(&self.kept, &other.kept)
            && same(&self.own, &other.own)
            && self.steps.len() == other.steps.len()
            && steps.all(|(a, b)| Arc::ptr_eq(a, b))
            && (&self.name, self.moved) == (&other.name, other.moved)
    }
}

/// The rules that a sheet of its own has, ready to be written.
pub(crate) struct Written {
    pub old: String,
    /// The extension with those in the newer form.
    pub new: String,
    pub lost: bool,
}

/// `None` if the rules are still those of the file. `is_guest` says that they go into a
/// sheet which does not have the names of the file.
pub(crate) fn written(
    wb: &Workbook,
    index: usize,
    is_guest: bool,
    family: Family,
) -> Option<Written> {
    family.own(wb.sheets.get(index)?)?;
    let mut all = Written {
        old: String::new(),
        new: String::new(),
        lost: false,
    };
    let Some((xml, lost)) = now(wb, index, family) else {
        all.lost = has_lost(wb, index, family);
        return Some(all);
    };
    all.lost = lost;
    let doc = Document::parse(&xml).ok()?;
    for node in rules_in(doc.root_element(), family) {
        let xml = match is_guest {
            true => with_names(node),
            false => raw(node).to_owned(),
        };
        match node.tag_name().name() {
            "ext" => all.new.push_str(&xml),
            _ => all.old.push_str(&xml),
        }
    }
    Some(all)
}

/// The XML of an element with the namespaces that the elements around it declare.
fn with_names(node: Node<'_, '_>) -> String {
    let xml = raw(node);
    let tag = &xml[..tag_len(xml)];
    let at = 1 + tag_name(&xml[1..]).len();
    let names = node.namespaces().filter_map(|space| {
        let name = match space.name() {
            Some("xml") => return None,
            Some(prefix) => format!("xmlns:{prefix}"),
            None => "xmlns".to_owned(),
        };
        (!declares(tag, &name)).then(|| format!(r#" {name}="{}""#, super::xml::escape(space.uri())))
    });
    let names: String = names.collect();
    // Marks for people who edit together, which need more than their names.
    let marks = node.descendants().flat_map(|n| n.attributes());
    let marks = marks.filter(|a| a.namespace() == Some(adjust::REVISION));
    let mut edits = Edits::new(node.document().input_text());
    marks.for_each(|mark| edits.replace(mark.range(), ""));
    let start = node.range().start + at;
    edits.replace(start..start, names);
    edits.finish_part(node.range())
}

/// Whether the rules of a sheet can follow when the rows `first..=last` are sorted. One for
/// all of them is still one for all of them.
pub(crate) fn can_sort(wb: &Workbook, index: usize, first: u32, last: u32) -> bool {
    let sheet = &wb.sheets[index];
    if !sheet.has_conditional_formats {
        return true;
    }
    if sheet.rules.is_none() && wb.source.is_none() {
        return false;
    }
    let Some(xml) = sheet_with_rules(wb, index) else {
        return !sheet.moved;
    };
    let Ok(doc) = Document::parse(&xml) else {
        return false;
    };
    let mut nodes = rules_in(doc.root_element(), Family::Formats).flat_map(|n| n.descendants());
    nodes.all(|node| {
        let areas = match node.tag_name().name() {
            "conditionalFormatting" => node.attribute("sqref"),
            "sqref" => node.text(),
            _ => None,
        };
        let areas = areas.and_then(super::steps::read_areas).unwrap_or_default();
        areas.iter().all(|area| {
            area.end_row < first
                || area.start_row > last
                || (area.start_row <= first && area.end_row >= last)
        })
    })
}

/// The cells of `areas` that are in none of `holes`.
pub(crate) fn all_without(areas: &[MergedRange], holes: &[MergedRange]) -> Vec<MergedRange> {
    let mut left = areas.to_vec();
    for hole in holes {
        let parts = left.iter().flat_map(|area| steps::without(*area, *hole));
        left = parts.collect();
    }
    left
}

/// Take cells away from all rules of a sheet that is in the form of [`alone`]. `Err` if
/// one of them cannot do without these cells.
///
/// `spared` has cells that a block of rules keeps, each with the place in the text where
/// the block starts.
pub(crate) fn clear(
    xml: &str,
    cells: &[MergedRange],
    spared: &[(usize, Vec<MergedRange>)],
) -> Result<String, ()> {
    clear_of(xml, cells, spared, Family::Formats)
}

/// The same for either family.
pub(crate) fn clear_of(
    xml: &str,
    cells: &[MergedRange],
    spared: &[(usize, Vec<MergedRange>)],
    family: Family,
) -> Result<String, ()> {
    clear_blocks(xml, family, |block, edits| {
        let start = block.range().start;
        let mut own = Cow::Borrowed(cells);
        for (_, spared) in spared.iter().filter(|(at, _)| *at == start) {
            own = Cow::Owned(all_without(&own, spared));
        }
        adjust::take_away(block, &own, edits, None)
    })
}

/// The untouched blocks still need to follow references to the cells being cut.
pub(crate) fn clear_for_move(
    xml: &str,
    cells: &[MergedRange],
    protected: &std::collections::HashSet<usize>,
    home: &str,
    step: &steps::Step,
) -> Result<String, ()> {
    let track = Track {
        before: &[],
        steps: &[Arc::new(step.clone())],
        home,
    };
    clear_blocks(xml, Family::Formats, |block, edits| {
        if protected.contains(&block.range().start) {
            return Ok(());
        }
        adjust::take_away(block, cells, edits, Some(track))
    })
}

fn clear_blocks<'a>(
    xml: &'a str,
    family: Family,
    take_away: impl Fn(Node<'_, 'a>, &mut Edits<'a>) -> Result<(), ()>,
) -> Result<String, ()> {
    let doc = Document::parse(xml).map_err(|_| ())?;
    let mut edits = Edits::new(xml);
    let mut nodes = Vec::new();
    for node in rules_in(doc.root_element(), family) {
        for part in items(node, family) {
            take_away(part, &mut edits)?;
        }
        nodes.push(node.range());
    }
    let mut edits = edits.into_list();
    priorities::distinct(xml, &nodes, &mut edits);
    let mut all = Edits::new(xml);
    for (range, with) in edits {
        all.replace(range, with);
    }
    Ok(tidy(all.finish()))
}

/// Leave out what has no rules in it any more.
pub(crate) fn tidy(mut xml: String) -> String {
    loop {
        let Ok(doc) = Document::parse(&xml) else {
            return xml;
        };
        let mut edits = Edits::new(&xml);
        let mut is_done = true;
        for node in doc.root_element().descendants() {
            let has = |name: &str| child(node, name).is_some();
            let is_empty = match node.tag_name().name() {
                "conditionalFormatting" => !has("cfRule"),
                "conditionalFormattings" => !has("conditionalFormatting"),
                "dataValidations" => {
                    let items = elements(node).filter(|n| n.tag_name().name() == "dataValidation");
                    let count = items.count().to_string();
                    let is_right = node.attribute("count").is_none_or(|old| old == count);
                    if count != "0" && !is_right {
                        edits.attribute(node, "count", Some(&count));
                        is_done = false;
                    }
                    count == "0"
                }
                "extLst" | "ext" => elements(node).next().is_none(),
                _ => false,
            };
            if is_empty {
                edits.remove(node);
                is_done = false;
            }
        }
        if is_done {
            return xml;
        }
        let new = edits.finish();
        drop(doc);
        xml = new;
    }
}
