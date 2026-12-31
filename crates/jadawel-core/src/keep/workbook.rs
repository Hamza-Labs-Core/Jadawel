// SPDX-License-Identifier: MPL-2.0
//! The XML of the workbook: the one in the file, with what changed in the model.
use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node};

use super::plan::Plan;
use super::xml::{adopt, child, elements, escape, is_on, place, raw, Edits};
use super::R;
use crate::losses::LossKind;

/// The order of the parts of a workbook.
pub(super) const ORDER: [&str; 18] = [
    "fileVersion",
    "fileSharing",
    "workbookPr",
    "workbookProtection",
    "bookViews",
    "sheets",
    "functionGroups",
    "externalReferences",
    "definedNames",
    "calcPr",
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "extLst",
];

/// A name and the sheet it belongs to.
type Name = (Option<usize>, String);

/// Write the workbook, or `None` if nothing in it changes.
///
/// `ids` are the links to the sheets, `gone` the links that are not written, and `changed`
/// says whether any other part is a new one.
pub(super) fn write(
    plan: &Plan<'_>,
    xml: &str,
    rebuilt: &str,
    ids: &[&str],
    gone: &HashSet<String>,
    changed: bool,
) -> Option<Option<String>> {
    let wb = plan.wb;
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let new_doc = Document::parse(rebuilt).ok()?;
    let new = new_doc.root_element();
    let mut edits = Edits::new(xml);
    let list = child(root, "sheets")?;
    let old: Vec<Node<'_, '_>> = elements(list)
        .filter(|n| n.tag_name().name() == "sheet")
        .collect();
    // The place in the file of each sheet of the model.
    let from: Vec<Option<usize>> = plan
        .sheets
        .iter()
        .zip(ids)
        .map(|(own, id)| {
            let position = own.kept.filter(|_| !own.copy)?.position;
            let same = old.get(position)?.attribute((R, "id")) == Some(id);
            same.then_some(position)
        })
        .collect();
    let now = |position: usize| from.iter().position(|p| *p == Some(position));

    // The list of sheets.
    let mut other = from.len() != old.len();
    let mut number = old
        .iter()
        .filter_map(|n| n.attribute("sheetId")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    let mut sheets = String::new();
    let mut numbers = Vec::new();
    for ((index, sheet), id) in wb.sheets.iter().enumerate().zip(ids) {
        let state = sheet.visibility.as_deref();
        if let Some(position) = from[index] {
            let node = old[position];
            numbers.push(node.attribute("sheetId").unwrap_or_default().to_owned());
            let same =
                node.attribute("name") == Some(&*sheet.name) && node.attribute("state") == state;
            other |= position != index || !same;
            if same {
                sheets += raw(node);
                continue;
            }
            let text = raw(node);
            let start = node.range().start;
            let mut parts = Vec::new();
            for attribute in node.attributes() {
                let value = match attribute.name() {
                    "name" => Some(&*sheet.name),
                    "state" => state,
                    _ => continue,
                };
                let range = attribute.range();
                let new = value.map(|v| format!("{}=\"{}\"", attribute.name(), escape(v)));
                parts.push((
                    range.start - start..range.end - start,
                    new.unwrap_or_default(),
                ));
            }
            let mut text = text.to_owned();
            parts.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
            for (range, new) in parts {
                text.replace_range(range, &new);
            }
            if let Some(state) = state.filter(|_| !node.has_attribute("state")) {
                let at = 1 + super::xml::tag_name(&text[1..]).len();
                text.insert_str(at, &format!(" state=\"{}\"", escape(state)));
            }
            sheets += &text;
        } else {
            other = true;
            number = number.checked_add(1)?;
            numbers.push(number.to_string());
            let state = state.map_or(String::new(), |s| format!(" state=\"{}\"", escape(s)));
            let new = format!(
                r#"<sheet xmlns:r="{R}" name="{}" sheetId="{number}"{state} r:id="{}"/>"#,
                escape(&sheet.name),
                escape(id)
            );
            sheets += &adopt(&new, root);
        }
    }
    if other {
        let text = raw(list);
        let start = super::xml::tag_len(text);
        let tag = text[..start].trim_end_matches("/>").trim_end_matches('>');
        let name = super::xml::tag_name(&tag[1..]);
        edits.replace(list.range(), format!("{tag}>{sheets}</{name}>"));
        views(plan, root, new, &now, &mut edits);
    }

    let tag = "workbookProtection";
    let previous = child(root, tag);
    let current = child(new, tag);
    if previous.map(raw) != current.map(raw) {
        other = true;
        let range = previous.map(|n| n.range()).unwrap_or_else(|| {
            let at = place(root, &ORDER, tag);
            at..at
        });
        edits.replace(
            range,
            current.map(|n| adopt(raw(n), root)).unwrap_or_default(),
        );
    }
    let macros = plan.lost.contains(LossKind::Macros);
    other |= names(root, new, &now, macros, &mut edits)?;
    // A named view of a sheet that is gone opens the first one that is there.
    let first = wb.sheets.iter().position(|sheet| sheet.is_visible());
    let first = first.and_then(|index| numbers.get(index));
    for view in child(root, "customWorkbookViews")
        .into_iter()
        .flat_map(elements)
    {
        let open = view.attribute("activeSheetId").unwrap_or_default();
        if !numbers.iter().any(|number| number == open) {
            edits.attribute(view, "activeSheetId", first.map(String::as_str));
            other = true;
        }
    }
    let extensions = child(root, "extLst").into_iter().flat_map(elements);
    let mut left = child(root, "extLst").map_or(0, |list| elements(list).count());
    for part in elements(root).chain(extensions) {
        if matches!(part.tag_name().name(), "sheets" | "extLst") {
            continue;
        }
        let links: Vec<_> = part
            .descendants()
            .filter(|n| n.has_attribute((R, "id")))
            .collect();
        let is_gone = |n: &&Node<'_, '_>| gone.contains(n.attribute((R, "id")).unwrap_or_default());
        let lost: Vec<_> = links.iter().filter(is_gone).collect();
        if lost.is_empty() {
            continue;
        }
        other = true;
        if lost.len() == links.len() {
            edits.remove(part);
            if part.tag_name().name() == "ext" {
                left -= 1;
            }
        } else {
            for node in lost {
                edits.remove(*node);
            }
        }
    }
    if let Some(list) = child(root, "extLst").filter(|list| left == 0 && list.has_children()) {
        edits.remove(list);
    }
    let settings_changed = wb.calculation != crate::calculation::Calculation::read(root);
    if !other && !changed && !settings_changed {
        return Some(None);
    }
    // Values of formulas that only Excel knows may be old by now.
    match child(root, "calcPr") {
        Some(node) => {
            edits.attribute(node, "fullCalcOnLoad", Some("1"));
            if settings_changed {
                for (k, v) in wb.calculation.attributes() {
                    edits.attribute(node, k, Some(&v));
                }
            }
        }
        None => {
            let at = place(root, &ORDER, "calcPr");
            edits.replace(at..at, adopt(&wb.calculation.xml(), root));
        }
    }
    Some(Some(edits.finish()))
}

/// The windows show the same sheets as before, wherever these are now.
fn views(
    plan: &Plan<'_>,
    root: Node<'_, '_>,
    new: Node<'_, '_>,
    now: &dyn Fn(usize) -> Option<usize>,
    edits: &mut Edits<'_>,
) {
    let sheets = &plan.wb.sheets;
    let visible = |index: &usize| sheets.get(*index).is_some_and(|s| s.is_visible());
    let first = sheets.iter().position(|s| s.is_visible()).unwrap_or(0);
    let Some(list) = child(root, "bookViews") else {
        if let Some(views) = child(new, "bookViews") {
            let at = place(root, &ORDER, "bookViews");
            edits.replace(at..at, adopt(raw(views), root));
        }
        return;
    };
    for view in elements(list).filter(|n| n.tag_name().name() == "workbookView") {
        for name in ["activeTab", "firstSheet"] {
            let old = view.attribute(name).and_then(|v| v.parse().ok());
            let index = now(old.unwrap_or(0)).filter(visible).unwrap_or(first);
            let text = index.to_string();
            let value = (index > 0 || old.is_some()).then_some(&*text);
            edits.attribute(view, name, value);
        }
    }
}

/// Bring the defined names up to date. Returns whether any of them changed.
fn names(
    root: Node<'_, '_>,
    new: Node<'_, '_>,
    now: &dyn Fn(usize) -> Option<usize>,
    macros: bool,
    edits: &mut Edits<'_>,
) -> Option<bool> {
    let list = |root| {
        let names = child(root, "definedNames").into_iter().flat_map(elements);
        names.filter(|n| n.tag_name().name() == "definedName")
    };
    let sheet = |node: Node<'_, '_>| match node.attribute("localSheetId") {
        Some(id) => id.parse().map(Some).ok(),
        None => Some(None),
    };
    let text = |node: Node<'_, '_>| node.text().unwrap_or_default().trim().to_owned();
    let mut left: HashMap<Name, Node<'_, '_>> = HashMap::new();
    for node in list(new) {
        left.insert((sheet(node)?, node.attribute("name")?.to_owned()), node);
    }
    let order: Vec<Name> = list(new)
        .filter_map(|n| Some((sheet(n)?, n.attribute("name")?.to_owned())))
        .collect();

    let mut changed = false;
    let mut kept = 0;
    let mut known = HashSet::new();
    for node in list(root) {
        let name = node.attribute("name").unwrap_or_default();
        let is_macro = ["vbProcedure", "xlm", "function"]
            .iter()
            .any(|a| is_on(node.attribute(*a)))
            && !name.starts_with("_xl");
        let place = match sheet(node) {
            Some(Some(old)) => now(old).map(Some),
            Some(None) => Some(None),
            None => None,
        };
        let key = place.map(|place| (place, name.to_owned()));
        let value = key.as_ref().and_then(|key| left.get(key));
        // The reader does not know a name without a value.
        let is_empty = node.text().is_none();
        let Some(place) = place.filter(|_| (value.is_some() || is_empty) && !(macros && is_macro))
        else {
            edits.remove(node);
            known.extend(key);
            changed = true;
            continue;
        };
        kept += 1;
        if let Some(place) = place {
            let index = place.to_string();
            changed |= node.attribute("localSheetId") != Some(&*index);
            edits.attribute(node, "localSheetId", Some(&index));
        }
        if let Some(new) = value {
            let comment = new.attribute("comment");
            if node.attribute("comment") != comment {
                changed = true;
                edits.attribute(node, "comment", comment);
            }
        }
        if let Some(value) = value.map(|n| text(*n)).filter(|new| *new != text(node)) {
            changed = true;
            let mut content = node.children();
            let first = content.next()?.range().start;
            let last = content
                .next_back()
                .map_or(node.first_child()?.range().end, |n| n.range().end);
            edits.replace(first..last, crate::table_xml::escape_xml_text(&value));
        }
        known.extend(key);
    }
    let added: String = order
        .iter()
        .filter(|name| !known.contains(*name))
        .filter_map(|name| left.get(name))
        .map(|node| adopt(raw(*node), root))
        .collect();
    let old = child(root, "definedNames");
    if added.is_empty() {
        if let Some(old) = old.filter(|_| kept == 0 && changed) {
            // An empty list is not allowed.
            edits.remove(old);
        }
        return Some(changed);
    }
    match old {
        Some(old) => edits.append(old, &added),
        None => {
            let at = place(root, &ORDER, "definedNames");
            let list = adopt("<definedNames>", root);
            edits.replace(at..at, format!("{list}{added}</definedNames>"));
        }
    }
    Some(true)
}
