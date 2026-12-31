// SPDX-License-Identifier: MPL-2.0
//! The rules of a sheet in the form of the file. An element is only written again when its
//! own rule changes.
use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node};

use super::spec::*;
use crate::formula::eval::{Checks, Shared};
use crate::keep::{
    child, elements, is_on, raw, read_areas, relative, tag_name, write_areas, Edits, Family,
};
use crate::model::{MergedRange, Workbook};
use crate::rules::typed::read_share;
use crate::rules::{refuse, rule_formula, typed_number, Compare};
use crate::table_xml::{escape_xml_attr, escape_xml_text};
use crate::typing::number_text;
use crate::xml_text::{from_file, to_attribute};
use crate::Result;

const ITEM: &str = "dataValidation";
const LIST: &str = "dataValidations";
/// The format allows no more.
pub(crate) const MAX_ENTRIES: usize = 65_534;
/// What Excel takes for a list that is typed.
pub(super) const MAX_ITEMS: usize = 255;
/// What Excel takes for a formula in such a rule.
const MAX_FORMULA: usize = 255;
const COMPATIBILITY: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const QUOTED: &str = "http://schemas.microsoft.com/office/spreadsheetml/2011/1/ac";
/// The attributes that say what a rule does. All others stay when it is changed.
pub(super) const KNOWN: [&str; 13] = [
    "type",
    "errorStyle",
    "operator",
    "allowBlank",
    "showDropDown",
    "showInputMessage",
    "showErrorMessage",
    "errorTitle",
    "error",
    "promptTitle",
    "prompt",
    "sqref",
    "count",
];
/// The formulas of two rules are compared as if both were written for this cell.
const SOMEWHERE: (u32, u32) = (500_000, 8_000);
const REVISION: &str = "http://schemas.microsoft.com/office/spreadsheetml/2014/revision";
/// Tells the rules that were just written from the others. It never gets into a file.
const MARK: &str = "jadawel-new";

/// The rules of a sheet, in the older form and then in the newer one.
pub(super) fn entries<'a, 'i>(root: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    let newer = child(root, "extLst").into_iter().flat_map(elements);
    let lists = elements(root)
        .chain(newer.flat_map(elements))
        .filter(|n| n.tag_name().name() == LIST);
    lists
        .flat_map(elements)
        .filter(|n| n.tag_name().name() == ITEM)
        .collect()
}

/// Whether the hints of the whole sheet are off.
pub(super) fn hides_hints(node: Node<'_, '_>) -> bool {
    let list = node.parent_element();
    list.is_some_and(|list| is_on(list.attribute("disablePrompts")))
}

fn text(node: Node<'_, '_>) -> Option<String> {
    let texts = node.descendants().filter(|n| n.is_text());
    let text: String = texts.filter_map(|n| n.text()).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

pub(super) fn areas_of(node: Node<'_, '_>) -> Vec<MergedRange> {
    let areas = match child(node, "sqref") {
        Some(list) => text(list),
        None => node.attribute("sqref").map(str::to_owned),
    };
    areas.as_deref().and_then(read_areas).unwrap_or_default()
}

/// One of the two formulas, without an equals sign.
pub(super) fn formula(node: Node<'_, '_>, name: &str) -> Option<String> {
    let formula = child(node, name).and_then(text)?;
    Some(formula.trim_start_matches('=').to_owned())
}

/// The items of a list that is written in the rule itself.
pub(super) fn items_in(formula: &str) -> Option<Vec<String>> {
    let inner = formula.strip_prefix('"')?.strip_suffix('"')?;
    if inner.replace("\"\"", "").contains('"') {
        return None;
    }
    let inner = inner.replace("\"\"", "\"");
    let items = inner
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty());
    Some(items.map(str::to_owned).collect())
}

/// The items of a list that has some in quotes, because they have commas. Excel keeps it in an
/// element of its own, with a text for older programs beside it.
pub(super) fn quoted_items(node: Node<'_, '_>) -> Option<Vec<String>> {
    if node.attribute("type") != Some("list") || child(node, "formula1").is_some() {
        return None;
    }
    let is = |n: &Node<'_, '_>, space: &str, name: &str| {
        n.tag_name().namespace() == Some(space) && n.tag_name().name() == name
    };
    let both = elements(node).find(|n| is(n, COMPATIBILITY, "AlternateContent"))?;
    let choices = elements(both).filter(|n| is(n, COMPATIBILITY, "Choice"));
    let list = choices
        .flat_map(elements)
        .find(|n| is(n, QUOTED, "list"))
        .and_then(text)?;
    let items = split_items(&list, &[',']);
    (!items.is_empty()).then_some(items)
}

/// The same element for these items.
pub(super) fn quoted_list(items: &[String], own: &str) -> String {
    let list = items_text(items, ",", &[',', '"']);
    let list = escape_xml_text(&crate::xml_text::to_file(&list));
    let plain = format!("\"{}\"", items.join(",").replace('"', "\"\""));
    let plain = escape_xml_text(&crate::xml_text::to_file(&plain));
    format!(
        "<mc:AlternateContent xmlns:mc=\"{COMPATIBILITY}\" xmlns:x12ac=\"{QUOTED}\">\
         <mc:Choice Requires=\"x12ac\"><x12ac:list>{list}</x12ac:list></mc:Choice>\
         <mc:Fallback><{own}formula1>{plain}</{own}formula1></mc:Fallback>\
         </mc:AlternateContent>"
    )
}

/// What a rule has besides its cells and formulas, which only its own program understands.
pub(super) fn others<'a, 'i>(node: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    let is_quoted = quoted_items(node).is_some();
    elements(node)
        .filter(|part| match part.tag_name().name() {
            "sqref" => false,
            "formula1" | "formula2" => elements(*part).any(|n| n.tag_name().name() != "f"),
            "AlternateContent" => !is_quoted,
            _ => true,
        })
        .collect()
}

pub(super) fn compare(node: Node<'_, '_>) -> Option<Compare> {
    let name = node.attribute("operator").unwrap_or("between");
    Compare::ALL.into_iter().find(|c| c.name() == name)
}

/// What is typed for a limit that the file has.
fn shown(wb: &Workbook, kind: Kind, formula: &str) -> String {
    let Some(n) = formula.parse().ok().filter(|n: &f64| n.is_finite()) else {
        return format!("={}", wb.typed_formula(formula));
    };
    let moment = match kind {
        Kind::Date => number_text(wb, n, "yyyy-mm-dd"),
        Kind::Time => number_text(wb, n, "hh:mm"),
        _ => None,
    };
    moment.unwrap_or_else(|| wb.region.signs().of_plain(formula.to_owned()))
}

/// `None` for the test if it says more than can be written again.
pub(super) fn read(wb: &Workbook, node: Node<'_, '_>) -> EntryRule {
    let test = || -> Option<EntryTest> {
        let one = || formula(node, "formula1");
        Some(match node.attribute("type").unwrap_or("none") {
            "none" => EntryTest::Any,
            "list" => {
                if let Some(items) = quoted_items(node) {
                    return Some(EntryTest::List(ListSource::Items(items)));
                }
                let formula = one()?;
                EntryTest::List(match items_in(&formula) {
                    Some(items) => ListSource::Items(items),
                    None => ListSource::Cells(format!("={}", wb.typed_formula(&formula))),
                })
            }
            "custom" => EntryTest::Formula(format!("={}", wb.typed_formula(&one()?))),
            name => {
                let kind = Kind::ALL.into_iter().find(|kind| kind.name() == name)?;
                let compare = compare(node)?;
                let two = match compare.needs_two() {
                    true => shown(wb, kind, &formula(node, "formula2")?),
                    false => String::new(),
                };
                EntryTest::Limit(kind, compare, shown(wb, kind, &one()?), two)
            }
        })
    };
    let note = |title: &str, text: &str| {
        let read = |name: &str| from_file(node.attribute(name).unwrap_or_default()).into_owned();
        Note {
            title: read(title),
            text: read(text),
        }
    };
    let severity = match node.attribute("errorStyle").unwrap_or("stop") {
        "stop" => Some(Severity::Stop),
        "warning" => Some(Severity::Warning),
        "information" => Some(Severity::Information),
        _ => None,
    };
    EntryRule {
        test: test()
            .filter(|_| severity.is_some())
            .unwrap_or(EntryTest::Other),
        allows_blank: is_on(node.attribute("allowBlank")),
        // The name of the attribute says the opposite of what it does.
        has_button: !is_on(node.attribute("showDropDown")),
        shows_hint: is_on(node.attribute("showInputMessage")),
        hint: note("promptTitle", "prompt"),
        shows_error: is_on(node.attribute("showErrorMessage")),
        severity: severity.unwrap_or(Severity::Stop),
        error: note("errorTitle", "error"),
    }
}

/// A typed formula as the file has it.
fn own_formula(wb: &Workbook, typed: &str) -> Result<String> {
    let formula = rule_formula(wb, typed, true)?;
    match is_long(&formula) {
        true => Err(refuse(FORMULA_LENGTH_MESSAGE)),
        false => Ok(formula),
    }
}

/// A limit as the file has it.
fn limit(wb: &Workbook, kind: Kind, typed: &str) -> Result<String> {
    let typed = typed.trim();
    if let Some(formula) = typed.strip_prefix('=') {
        return own_formula(wb, formula);
    }
    if typed.is_empty() {
        return Err(refuse(NO_VALUE_MESSAGE));
    }
    let number = match kind {
        Kind::Date | Kind::Time => match crate::typing::typed(wb, 0, typed).0 {
            crate::model::CellValue::Number(n) => Some(n),
            _ => None,
        },
        _ => {
            let share = typed.strip_suffix(['%', '٪']).and_then(|share| {
                let plain = wb.region.plain(share);
                read_share(&wb.region.standard(plain.trim())?)
            });
            share.or_else(|| typed_number(typed, wb.region))
        }
    };
    let number = number.ok_or_else(|| {
        refuse(match kind {
            Kind::Date => NO_DATE_MESSAGE,
            Kind::Time => NO_TIME_MESSAGE,
            _ => NO_NUMBER_MESSAGE,
        })
    })?;
    Ok(crate::write::number(number))
}

/// What the file has for a rule besides its cells.
struct Parts {
    attributes: String,
    one: Option<String>,
    two: Option<String>,
    /// The items of a list instead, if some have commas.
    quoted: Option<Vec<String>>,
}

fn parts(wb: &Workbook, sheet: usize, rule: &EntryRule, first: (u32, u32)) -> Result<Parts> {
    let (mut name, mut compare) = (None, None);
    let (mut one, mut two, mut quoted) = (None, None, None);
    match &rule.test {
        EntryTest::Other => return Err(refuse(OTHER_ENTRY_MESSAGE)),
        EntryTest::Any if !rule.shows_hint || rule.hint.is_empty() => {
            return Err(refuse(NOTHING_MESSAGE));
        }
        EntryTest::Any => {}
        EntryTest::Limit(kind, how, low, high) => {
            (name, compare) = (Some(kind.name()), Some(*how));
            let low = limit(wb, *kind, low)?;
            if how.needs_two() {
                let high = limit(wb, *kind, high)?;
                let number = |text: &str| text.parse::<f64>().ok();
                if number(&low).zip(number(&high)).is_some_and(|(a, b)| a > b) {
                    return Err(refuse(ORDER_MESSAGE));
                }
                two = Some(high);
            }
            one = Some(low);
        }
        EntryTest::List(ListSource::Items(items)) => {
            name = Some("list");
            let items = items.iter().map(|item| item.trim().to_owned());
            let items: Vec<String> = items.filter(|item| !item.is_empty()).collect();
            if items.is_empty() {
                return Err(refuse(NO_ITEMS_MESSAGE));
            }
            let has_comma = items.iter().any(|item| item.contains(','));
            let text = match has_comma {
                true => items_text(&items, ",", &[',', '"']),
                false => items.join(","),
            };
            if text.encode_utf16().count() > MAX_ITEMS {
                return Err(refuse(ITEMS_LENGTH_MESSAGE));
            }
            if has_comma {
                quoted = Some(items);
            } else {
                one = Some(format!("\"{}\"", text.replace('"', "\"\"")));
            }
        }
        EntryTest::List(ListSource::Cells(typed)) => {
            name = Some("list");
            let formula = own_formula(wb, typed.trim().trim_start_matches('='))?;
            check_list(wb, (sheet, first.0, first.1), &formula)?;
            one = Some(formula);
        }
        EntryTest::Formula(typed) => {
            name = Some("custom");
            let typed = typed.trim().trim_start_matches('=');
            one = Some(own_formula(wb, typed)?);
        }
    }
    for (note, most, message) in [
        (&rule.hint, 255, HINT_LENGTH_MESSAGE),
        (&rule.error, 225, ERROR_LENGTH_MESSAGE),
    ] {
        if note.title.encode_utf16().count() > 32 {
            return Err(refuse(TITLE_LENGTH_MESSAGE));
        }
        if note.text.encode_utf16().count() > most {
            return Err(refuse(message));
        }
    }
    let mut attributes = String::new();
    let mut put = |name: &str, value: &str| {
        let value = escape_xml_attr(&to_attribute(value));
        attributes.push_str(&format!(" {name}=\"{value}\""));
    };
    if let Some(name) = name {
        put("type", name);
    }
    match rule.severity {
        Severity::Stop => {}
        Severity::Warning => put("errorStyle", "warning"),
        Severity::Information => put("errorStyle", "information"),
    }
    if let Some(compare) = compare.filter(|compare| *compare != Compare::Between) {
        put("operator", compare.name());
    }
    let is_list = matches!(rule.test, EntryTest::List(_));
    for (name, on) in [
        ("allowBlank", rule.allows_blank),
        ("showDropDown", is_list && !rule.has_button),
        ("showInputMessage", rule.shows_hint),
        ("showErrorMessage", rule.shows_error),
    ] {
        if on {
            put(name, "1");
        }
    }
    for (name, text) in [
        ("errorTitle", &rule.error.title),
        ("error", &rule.error.text),
        ("promptTitle", &rule.hint.title),
        ("prompt", &rule.hint.text),
    ] {
        if !text.is_empty() {
            put(name, &text.replace("\r\n", "\n"));
        }
    }
    Ok(Parts {
        attributes,
        one,
        two,
        quoted,
    })
}

pub(crate) fn is_long(formula: &str) -> bool {
    formula.encode_utf16().count() > MAX_FORMULA
}

/// Excel takes only cells in one row or column. While the formula has no result, as with a
/// list that waits for another cell, nothing is said against it.
fn check_list(wb: &Workbook, at: (usize, u32, u32), formula: &str) -> Result<()> {
    let mut shared = Shared::default();
    let Some(mut checks) = Checks::new(wb, &mut shared, None) else {
        return Ok(());
    };
    let Some(grid) = checks.grid(at, formula) else {
        return Ok(());
    };
    let Some((_, r1, c1, r2, c2)) = grid.place else {
        return Err(refuse(LIST_CELLS_MESSAGE));
    };
    if r1 != r2 && c1 != c2 {
        return Err(refuse(LIST_SHAPE_MESSAGE));
    }
    Ok(())
}

/// The element of a rule. `old` is the one that it takes the place of, whose form and other
/// attributes it keeps.
fn write(parts: &Parts, areas: &[MergedRange], old: Option<Node<'_, '_>>, prefix: &str) -> String {
    let areas = write_areas(areas);
    let formula = |text: &str| escape_xml_text(&crate::xml_text::to_file(text));
    let list = old.and_then(|old| child(old, "sqref"));
    let name = old.map_or_else(
        || format!("{prefix}{ITEM}"),
        |old| tag_name(&raw(old)[1..]).into(),
    );
    let mut out = format!("<{name} {MARK}=\"1\"");
    if let Some(old) = old {
        let text = old.document().input_text();
        let tag = &raw(old)[..tag_end(raw(old))];
        for space in names_in(tag) {
            out.push_str(&format!(" {space}"));
        }
        let kept = old.attributes();
        for other in kept.filter(|a| a.namespace().is_some() || !KNOWN.contains(&a.name())) {
            out.push_str(&format!(" {}", &text[other.range()]));
        }
    }
    out.push_str(&parts.attributes);
    let own = name.strip_suffix(ITEM).unwrap_or_default();
    let formulas = [("formula1", &parts.one), ("formula2", &parts.two)];
    let formulas = formulas
        .into_iter()
        .filter_map(|(n, f)| Some((n, f.as_deref()?)));
    match list {
        // The newer form has the cells and the formulas in elements of their own.
        Some(list) => {
            let cells = tag_name(&raw(list)[1..]);
            let of = cells.strip_suffix("sqref").unwrap_or_default();
            out.push('>');
            for (name, text) in formulas {
                let text = formula(text);
                out.push_str(&format!("<{own}{name}><{of}f>{text}</{of}f></{own}{name}>"));
            }
            out.push_str(&format!("<{cells}>{areas}</{cells}>"));
        }
        None => {
            out.push_str(&format!(" sqref=\"{areas}\">"));
            if let Some(items) = &parts.quoted {
                out.push_str(&quoted_list(items, own));
            }
            for (name, text) in formulas {
                out.push_str(&format!("<{own}{name}>{}</{own}{name}>", formula(text)));
            }
        }
    }
    out.push_str(&format!("</{name}>"));
    out
}

fn tag_end(xml: &str) -> usize {
    let mut quote = None;
    for (at, byte) in xml.bytes().enumerate() {
        match (quote, byte) {
            (Some(q), b) if q == b => quote = None,
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return at,
            _ => {}
        }
    }
    xml.len()
}

/// The namespaces that a tag declares, as they are written.
fn names_in(tag: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = tag;
    while let Some(at) = rest.find("xmlns") {
        let own = &rest[at..];
        let Some(open) = own.find(['"', '\'']) else {
            break;
        };
        let quote = &own[open..=open];
        let Some(close) = own[open + 1..].find(quote) else {
            break;
        };
        let end = open + 1 + close + 1;
        found.push(&own[..end]);
        rest = &own[end..];
    }
    found
}

/// The rules of a sheet on their own, as they are changed. See [`crate::keep::alone_of`].
pub(crate) struct Draft(pub String);

impl Draft {
    fn change(
        &mut self,
        edit: impl FnOnce(Node<'_, '_>, &mut Edits<'_>) -> Result<()>,
    ) -> Result<()> {
        let doc = Document::parse(&self.0).map_err(|_| refuse(crate::rules::RULE_GONE_MESSAGE))?;
        let mut edits = Edits::new(&self.0);
        edit(doc.root_element(), &mut edits)?;
        let new = edits.finish();
        drop(doc);
        self.0 = crate::keep::tidy_rules(new);
        Ok(())
    }

    /// Put a rule for each of these groups of cells in the place of the rule `old`, or behind
    /// the others. Each comes with the rule as it is written for its first cell.
    pub fn put(
        &mut self,
        wb: &Workbook,
        sheet: usize,
        old: Option<usize>,
        new: &[(EntryRule, Vec<MergedRange>)],
    ) -> Result<()> {
        self.change(|root, edits| {
            let all = entries(root);
            if all.len() + new.len() > MAX_ENTRIES {
                return Err(refuse(TOO_MANY_ENTRIES_MESSAGE));
            }
            let old = match old {
                Some(id) => Some(*all.get(id).ok_or_else(gone)?),
                None => None,
            };
            let prefix = prefix(root);
            let mut texts = String::new();
            for (index, (rule, areas)) in new.iter().enumerate() {
                let first = areas.first().map_or((0, 0), |a| (a.start_row, a.start_col));
                let parts = parts(wb, sheet, rule, first)?;
                // Two rules cannot have the same mark.
                let old = old.filter(|_| index == 0);
                // What is not known would be lost.
                if old.is_some_and(|old| !others(old).is_empty()) {
                    return Err(refuse(OTHER_ENTRY_MESSAGE));
                }
                if parts.quoted.is_some() && old.is_some_and(|old| child(old, "sqref").is_some()) {
                    return Err(refuse(ITEM_COMMA_MESSAGE));
                }
                texts.push_str(&write(&parts, areas, old, &prefix));
            }
            match old {
                // Only the older form can be next to rules without a prefix of their own.
                Some(old) if new.len() == 1 || child(old, "sqref").is_none() => {
                    edits.replace(old.range(), texts);
                }
                Some(old) => {
                    let first = texts
                        .find(&format!("<{prefix}{ITEM}"))
                        .unwrap_or(texts.len());
                    let rest = texts.split_off(first);
                    edits.replace(old.range(), texts);
                    append(root, edits, &rest, &prefix);
                }
                None => append(root, edits, &texts, &prefix),
            }
            Ok(())
        })
    }

    /// Take these cells from all rules but the ones that were just put here.
    pub fn clear_others(&mut self, cells: &[MergedRange]) -> Result<()> {
        let refuse = |()| refuse(crate::rules::CLEAR_MESSAGE);
        let doc = Document::parse(&self.0).map_err(|_| refuse(()))?;
        let all = entries(doc.root_element()).into_iter();
        let new = all.filter(|node| node.has_attribute(MARK));
        let spared: Vec<_> = new
            .map(|node| (node.range().start, cells.to_vec()))
            .collect();
        let cleared = crate::keep::clear_of(&self.0, cells, &spared, Family::Entries);
        let cleared = cleared.map_err(refuse)?;
        drop(doc);
        self.0 = cleared;
        self.change(|root, edits| {
            for node in entries(root) {
                edits.attribute(node, MARK, None);
            }
            Ok(())
        })
    }

    pub fn remove(&mut self, ids: &[usize]) -> Result<()> {
        self.change(|root, edits| {
            let all = entries(root);
            for id in ids {
                edits.remove(*all.get(*id).ok_or_else(gone)?);
            }
            Ok(())
        })
    }

    /// Give copied rules the cells where they land, which no other rule has any more. One
    /// that says the same gets more cells. Returns the looks of those that had no place.
    pub fn land(&mut self, copied: &[(&Copied, Vec<MergedRange>)]) -> Result<HashSet<String>> {
        let mut left = HashSet::new();
        self.change(|root, edits| {
            let all = entries(root);
            let mut known: HashMap<String, usize> = HashMap::new();
            for (id, node) in all.iter().enumerate() {
                known.entry(look(*node)).or_insert(id);
            }
            let mut joined: Vec<(Option<usize>, &Copied, Vec<MergedRange>)> = Vec::new();
            for (rule, areas) in copied {
                if areas.is_empty() {
                    continue;
                }
                let id = known.get(&rule.look).copied();
                let mut others = joined.iter_mut();
                match others.find(|other| other.0 == id && other.1.look == rule.look) {
                    Some((_, _, all)) => all.extend(areas),
                    None => joined.push((id, *rule, areas.clone())),
                }
            }
            let prefix = prefix(root);
            let mut texts = String::new();
            for (id, rule, mut areas) in joined {
                if let Some(id) = id {
                    areas.extend(areas_of(all[id]));
                }
                let areas = crate::edit::copy_rules::compact(areas);
                let is_one = !rule.is_relative || crate::keep::anchor(&areas).is_some();
                let groups: Vec<Vec<MergedRange>> = match is_one {
                    true => vec![areas],
                    false => areas.into_iter().map(|area| vec![area]).collect(),
                };
                let written = groups.iter().map(|areas| rule.at(areas, &prefix));
                let Some(written) = written.collect::<Option<Vec<String>>>() else {
                    // The cells of the other rule stay with it.
                    left.insert(rule.look.clone());
                    continue;
                };
                if let Some(id) = id {
                    edits.remove(all[id]);
                }
                texts.extend(written);
            }
            if all.len() + texts.matches(ITEM).count() / 2 > MAX_ENTRIES {
                return Err(refuse(TOO_MANY_ENTRIES_MESSAGE));
            }
            append(root, edits, &texts, &prefix);
            Ok(())
        })?;
        Ok(left)
    }
}

fn gone() -> crate::JadawelError {
    refuse(crate::rules::RULE_GONE_MESSAGE)
}

fn prefix(root: Node<'_, '_>) -> String {
    let name = tag_name(&raw(root)[1..]);
    name.strip_suffix("worksheet")
        .unwrap_or_default()
        .to_owned()
}

/// Add rules in the older form, which every program reads, also when they name other sheets.
fn append(root: Node<'_, '_>, edits: &mut Edits<'_>, rules: &str, prefix: &str) {
    if rules.is_empty() {
        return;
    }
    if let Some(list) = child(root, LIST) {
        edits.append(list, rules);
        return;
    }
    // The right number comes with the rest of the tidying.
    let list = format!("<{prefix}{LIST} count=\"0\">{rules}</{prefix}{LIST}>");
    match child(root, "extLst") {
        Some(newer) => edits.replace(newer.range().start..newer.range().start, list),
        None => edits.append(root, &list),
    }
}

/// All that a rule says, wherever its cells are. Two rules that say the same can be one.
fn look(node: Node<'_, '_>) -> String {
    let anchor = crate::keep::anchor(&areas_of(node));
    let mut marks: Vec<String> = (node.attributes())
        .filter(|a| a.name() != "sqref" && a.namespace() != Some(REVISION))
        .map(|a| {
            let value = match a.name() {
                "allowBlank" | "showDropDown" | "showInputMessage" | "showErrorMessage" => {
                    is_on(Some(a.value())).to_string()
                }
                _ => a.value().to_owned(),
            };
            format!("{}={value:?}", a.name())
        })
        .filter(|mark| !mark.ends_with("=\"false\""))
        .collect();
    marks.sort();
    for name in ["formula1", "formula2"] {
        let written = formula(node, name).unwrap_or_default();
        let moved = anchor.map(|anchor| relative(&written, anchor, SOMEWHERE));
        marks.push(moved.unwrap_or(written));
    }
    marks.extend(quoted_items(node).map(|items| items_text(&items, ",", &[',', '"'])));
    marks.extend(others(node).into_iter().map(|part| raw(part).to_owned()));
    marks.join("\n")
}

/// A rule that goes along with copied cells.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Copied {
    /// The element, in the older form. `None` if it has something that is not known, which
    /// would be lost.
    xml: Option<String>,
    pub look: String,
    anchor: Option<(u32, u32)>,
    is_relative: bool,
    /// Where it applies in the copy, counted from its first row and column.
    pub parts: Vec<MergedRange>,
}

impl Copied {
    fn of(node: Node<'_, '_>, parts: Vec<MergedRange>) -> Self {
        let formulas = ["formula1", "formula2"].map(|name| formula(node, name));
        let moves = |f: &String| !relative(f, (0, 0), (1, 1)).eq_ignore_ascii_case(f);
        let is_relative = formulas.iter().flatten().any(moves);
        let kept = node.attributes().filter(|a| a.namespace().is_none());
        let source = node.document().input_text();
        let attributes: String = kept
            .filter(|a| a.name() != "sqref")
            .map(|a| format!(" {}", &source[a.range()]))
            .collect();
        let quoted = quoted_items(node);
        let is_known = others(node).is_empty();
        let mut xml = format!("<{ITEM}{attributes}>");
        if let Some(items) = quoted {
            xml.push_str(&quoted_list(&items, ""));
        }
        for (name, formula) in ["formula1", "formula2"].iter().zip(&formulas) {
            if let Some(formula) = formula {
                xml.push_str(&format!("<{name}>{}</{name}>", escape_xml_text(formula)));
            }
        }
        xml.push_str(&format!("</{ITEM}>"));
        Self {
            xml: is_known.then_some(xml),
            look: look(node),
            anchor: crate::keep::anchor(&areas_of(node)),
            is_relative,
            parts,
        }
    }

    /// The element for these cells. `None` if a formula would leave the sheet.
    fn at(&self, areas: &[MergedRange], prefix: &str) -> Option<String> {
        let first = areas.first().map(|a| (a.start_row, a.start_col))?;
        let xml = self.xml.as_deref()?;
        let doc = Document::parse(xml).ok()?;
        let node = doc.root_element();
        let mut edits = Edits::new(xml);
        edits.attribute(node, "sqref", Some(&write_areas(areas)));
        if !prefix.is_empty() {
            edits.attribute(node, "xmlns", Some(crate::keep::MAIN));
        }
        for part in elements(node).filter(|n| n.tag_name().name() != "AlternateContent") {
            let old = text(part)?;
            if items_in(&old).is_none() && is_long(&old) {
                return None;
            }
            if self.is_relative {
                let new = relative(&old, self.anchor?, first);
                if new.matches("#REF!").count() > old.matches("#REF!").count() || is_long(&new) {
                    return None;
                }
                edits.text(part, &new);
            }
        }
        Some(edits.finish())
    }
}

/// The rules of the cells that are copied. `place` gives the part of an area that is copied,
/// where it is in the copy.
pub(crate) fn copied(
    xml: &str,
    place: impl Fn(&MergedRange) -> Option<MergedRange>,
) -> Vec<Copied> {
    let Ok(doc) = Document::parse(xml) else {
        return Vec::new();
    };
    let rules = entries(doc.root_element()).into_iter().filter_map(|node| {
        let parts: Vec<_> = areas_of(node).iter().filter_map(&place).collect();
        (!parts.is_empty()).then(|| Copied::of(node, parts))
    });
    rules.collect()
}
