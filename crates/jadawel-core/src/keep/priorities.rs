// SPDX-License-Identifier: MPL-2.0
//! Every formatting rule of a sheet has a priority of its own. A rule that became two takes
//! one more, and the rules after it follow in the same order as before.
use std::collections::BTreeMap;
use std::ops::Range;

use super::xml::{tag_len, tag_name, Edits};

/// Where the priorities of the rules in an XML text are written, and what they are.
fn priorities(xml: &str) -> Vec<(Range<usize>, u32)> {
    let mut found = Vec::new();
    for (start, _) in xml.match_indices('<') {
        let tag = &xml[start..start + tag_len(&xml[start..])];
        if tag_name(&tag[1..]).rsplit(':').next() != Some("cfRule") {
            continue;
        }
        let mut at = 0;
        while let Some(equals) = tag[at..].find('=').map(|len| at + len) {
            let name = tag[at..equals].split_ascii_whitespace().last();
            let Some(open) = tag[equals..].find(['"', '\'']).map(|len| equals + len) else {
                break;
            };
            let quote = &tag[open..=open];
            let Some(close) = tag[open + 1..].find(quote).map(|len| open + 1 + len) else {
                break;
            };
            if name == Some("priority") {
                if let Ok(priority) = tag[open + 1..close].trim().parse() {
                    found.push((start + open + 1..start + close, priority));
                }
            }
            at = close + 1;
        }
    }
    found
}

/// The changes to a sheet, with other priorities if a rule in one of its `nodes` has become
/// more than one.
pub(super) fn distinct(xml: &str, nodes: &[Range<usize>], edits: &mut Vec<(Range<usize>, String)>) {
    let inside = |node: &Range<usize>, range: &Range<usize>| {
        node.start <= range.start && range.end <= node.end
    };
    let texts: Vec<String> = nodes
        .iter()
        .map(|node| {
            let mut own = Edits::new(xml);
            for (range, with) in edits.iter().filter(|(range, _)| inside(node, range)) {
                own.replace(range.clone(), with.as_str());
            }
            own.finish_part(node.clone())
        })
        .collect();
    let mut counts = BTreeMap::<u32, i64>::new();
    for (_, priority) in nodes.iter().flat_map(|node| priorities(&xml[node.clone()])) {
        *counts.entry(priority).or_default() -= 1;
    }
    let mut all = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        for (range, priority) in priorities(text) {
            *counts.entry(priority).or_default() += 1;
            all.push((priority, index, range));
        }
    }
    if counts.values().all(|&more| more <= 0) {
        return;
    }
    // Rules with the same one stay in the order of the file.
    all.sort_by_key(|&(priority, ..)| priority);
    let mut new: Vec<Edits<'_>> = texts.iter().map(|text| Edits::new(text)).collect();
    let mut last = None;
    for (old, index, range) in all {
        let priority = last.map_or(old, |last: u32| old.max(last.saturating_add(1)));
        last = Some(priority);
        if priority != old {
            new[index].replace(range, priority.to_string());
        }
    }
    let new: Vec<String> = new.into_iter().map(Edits::finish).collect();
    for ((node, old), new) in nodes.iter().zip(&texts).zip(new) {
        if new != *old {
            edits.retain(|(range, _)| !inside(node, range));
            edits.push((node.clone(), new));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<s><c><cfRule type="top10" priority="2"/><x:cfRule priority = '1' text="priority=&quot;7"/></c><c><cfRule priority="3"/></c><d priority="2"/></s>"#;

    fn numbers(xml: &str) -> Vec<u32> {
        priorities(xml).into_iter().map(|(_, n)| n).collect()
    }

    #[test]
    fn only_rules_have_a_priority() {
        assert_eq!(numbers(XML), [2, 1, 3]);
    }

    #[test]
    fn two_parts_of_a_rule_come_before_the_next_rule() {
        let part = |text: &str| {
            let start = XML.find(text).unwrap();
            start..start + text.len()
        };
        let first = part(&XML[3..XML.find("</c>").unwrap() + 4]);
        let last = part(r#"<c><cfRule priority="3"/></c>"#);
        let nodes = [first.clone(), last];
        let twice = XML[first.clone()].repeat(2);
        let mut edits = vec![(first, twice)];
        distinct(XML, &nodes, &mut edits);
        let mut new = Edits::new(XML);
        edits
            .iter()
            .for_each(|(range, with)| new.replace(range.clone(), with.as_str()));
        let new = new.finish();
        assert_eq!(numbers(&new), [3, 1, 4, 2, 5]);
        assert!(new.ends_with(r#"<d priority="2"/></s>"#), "{new}");
    }

    #[test]
    fn rules_that_are_not_split_stay_as_they_are() {
        let xml = r#"<c><cfRule priority="2"/><cfRule priority="2"/><cfRule priority="9"/></c>"#;
        let mut edits = vec![(3..25, String::new())];
        let same = edits.clone();
        let whole = 0..xml.len();
        distinct(xml, std::slice::from_ref(&whole), &mut edits);
        assert_eq!(edits, same);
    }
}
