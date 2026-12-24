// SPDX-License-Identifier: MPL-2.0
//! The formatting rules of a sheet as a save would write them now: for the cells where they
//! are, and without those that have no right place any more.
use std::borrow::Cow;

use roxmltree::{Document, Node};

use super::steps::Track;
use super::xml::{child, elements, raw, Edits};
use super::{adjust, Kept};
use crate::model::Workbook;

const RULES: &str = "conditionalFormatting";

fn is_rule(node: Node<'_, '_>) -> bool {
    node.tag_name().name() == RULES
        || (node.tag_name().name() == "ext" && child(node, "conditionalFormattings").is_some())
}

/// The XML of a sheet without its cells, if there are formatting rules in it.
pub(crate) fn sheet_with_rules(wb: &Workbook, index: usize) -> Option<Cow<'_, str>> {
    let sheet = wb.sheets.get(index)?;
    let kept: &Kept = sheet.kept.as_deref()?;
    if !kept.shell.contains(RULES) {
        return None;
    }
    if wb.steps.is_empty() && !sheet.moved {
        return Some(Cow::Borrowed(&kept.shell));
    }
    let home = wb.source.as_ref().and_then(|s| s.names.get(&kept.position));
    let track = home.map(|home| Track {
        steps: &wb.steps,
        home,
    });
    // A copy has another name.
    let track = track.filter(|track| track.name().as_deref() == Some(&*sheet.name));
    if track.is_none() && sheet.moved {
        return None;
    }
    let doc = Document::parse(&kept.shell).ok()?;
    let root = doc.root_element();
    let list = child(root, "extLst").into_iter().flat_map(elements);
    let rules: Vec<_> = elements(root).chain(list).filter(|n| is_rule(*n)).collect();
    let mut edits = Edits::new(&kept.shell);
    let mut lost = false;
    for node in &rules {
        match track {
            Some(track) => {
                let outcome = adjust::element(track, *node);
                lost |= outcome.lost;
                if outcome.gone {
                    edits.remove(*node);
                }
                for (range, with) in outcome.edits {
                    edits.replace(range, with);
                }
            }
            // Other sheets may have changed since the copy was made.
            None if raw(*node).contains('!') => {
                lost = true;
                edits.remove(*node);
            }
            None => {}
        }
    }
    if lost {
        // One rule can be in two places, which belong together.
        let linked = |node: &&Node<'_, '_>| {
            node.tag_name().name() == "ext"
                || node.descendants().any(|n| n.tag_name().name() == "id")
        };
        rules.iter().filter(linked).for_each(|n| edits.remove(*n));
    }
    Some(Cow::Owned(edits.finish()))
}
