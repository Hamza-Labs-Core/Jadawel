// SPDX-License-Identifier: MPL-2.0
//! The slicers and the timelines of pivot tables. Slicers of tables stay as they are in the
//! file.
use super::*;
use crate::keep::{child, elements};

/// The last words of the relationships. Files write those of timelines in several ways.
const CACHES: [&str; 3] = ["slicerCache", "timelineCache", "timelineCaches"];
const CARDS: [&str; 3] = ["slicer", "timeline", "timelines"];

/// `paths` are the parts of the sheets, and `numbers` has the place of each sheet by the
/// number that the file gives it.
pub(super) fn read(
    zip: &mut SafeZip,
    wb: &mut Workbook,
    book: &HashMap<String, RelEntry>,
    paths: &[String],
    numbers: &HashMap<String, usize>,
    limits: &SecurityLimits,
) {
    let part = |rel: &RelEntry, kinds: &[&str], dir: &str| {
        let own = rel.rel_type.rsplit('/').next().unwrap_or_default();
        let is_one = kinds.iter().any(|kind| own.eq_ignore_ascii_case(kind));
        let fits = !rel.external && is_one;
        fits.then(|| resolve_ooxml_target(dir, &rel.target).ok())
            .flatten()
    };
    let mut caches = Vec::new();
    for rel in book.values() {
        let Some(path) = part(rel, &CACHES, "xl") else {
            continue;
        };
        if let Ok(Some(xml)) = zip.read_utf8(&path) {
            caches.push((path, xml));
        }
    }
    if caches.is_empty() {
        return;
    }
    // Until all of them are found.
    wb.unread_slicers = true;
    let mut count = 0;
    let mut known = Vec::new();
    let mut all = Vec::new();
    for (path, xml) in &caches {
        if let Ok(doc) = parse_xml_safe(path, xml, limits) {
            all.push((path, doc));
        }
    }
    for (sheet, path) in paths.iter().enumerate() {
        let Ok(rels) = load_part_rels(zip, path, limits) else {
            continue;
        };
        let dir = path.rsplit_once('/').map_or("", |p| p.0);
        let mut lists: Vec<_> = rels
            .values()
            .filter_map(|rel| part(rel, &CARDS, dir))
            .collect();
        if lists.is_empty() {
            continue;
        }
        lists.sort();
        let drawing = rels.values().find_map(|rel| part(rel, &["drawing"], dir));
        let drawing = drawing.and_then(|path| {
            let xml = zip.read_utf8(&path).ok().flatten()?;
            Some(anchors(&path, &xml, limits))
        });
        let places = drawing.unwrap_or_default();
        for list in lists {
            let Ok(Some(xml)) = zip.read_utf8(&list) else {
                continue;
            };
            let Ok(doc) = parse_xml_safe(&list, &xml, limits) else {
                continue;
            };
            for node in elements(doc.root_element()) {
                count += 1;
                let name = node.attribute("name").unwrap_or_default();
                let kind = node.tag_name().name();
                let place = places.get(&(kind == "timeline", name.to_owned()));
                let place = place.copied().unwrap_or_default();
                let cache = node.attribute("cache");
                let own = all.iter().find(|(_, doc)| {
                    let root = doc.root_element();
                    root.attribute("name") == cache && root.tag_name().name().starts_with(kind)
                });
                let Some((path, doc)) = own else {
                    continue;
                };
                let cache = doc.root_element();
                let id = wb.read_slicer(sheet, node, place, (path, cache), numbers);
                if let Some(id) = id.filter(|_| kind == "slicer") {
                    known.push((id, cache));
                }
            }
        }
    }
    wb.unread_slicers = count != wb.read_slicers.len();
    // Many slicers can have the same numbers.
    let mut definitions: HashMap<String, Option<String>> = HashMap::new();
    for (id, cache) in known {
        let Some(path) = wb.numbers_of(id) else {
            continue;
        };
        let xml = definitions
            .entry(path.clone())
            .or_insert_with(|| zip.read_utf8(&path).ok().flatten());
        let Some(xml) = xml else {
            continue;
        };
        if let Ok(doc) = parse_xml_safe(&path, xml, limits) {
            wb.read_marks(id, cache, doc.root_element());
        }
    }
    let targets = wb.sheets.iter().flat_map(|sheet| sheet.summaries.values());
    debug!(
        slicers = wb.read_slicers.len(),
        timelines = wb
            .read_slicers
            .iter()
            .filter(|(is_timeline, _)| *is_timeline)
            .count(),
        slicer_targets = targets.filter(|pivot| !pivot.slicers.is_empty()).count(),
        "read slicers of pivot tables"
    );
}

/// The cells under the slicers and the timelines of a drawing, by their kinds and names.
fn anchors(path: &str, xml: &str, limits: &SecurityLimits) -> HashMap<(bool, String), (u32, u32)> {
    let mut places = HashMap::new();
    let Ok(doc) = parse_xml_safe(path, xml, limits) else {
        return places;
    };
    for anchor in elements(doc.root_element()) {
        let mut inner = anchor.descendants();
        let slicer = inner.find(|node| {
            let name = node.tag_name();
            matches!(name.name(), "slicer" | "timeslicer")
                && name.namespace().is_some_and(|ns| ns.contains("/drawing/"))
        });
        let name = slicer.and_then(|node| {
            let is_timeline = node.tag_name().name() == "timeslicer";
            Some((is_timeline, node.attribute("name")?.to_owned()))
        });
        let from = child(anchor, "from");
        let number = |tag: &str| {
            let text = child(from?, tag)?.text()?;
            text.trim().parse::<u32>().ok()
        };
        if let (Some(name), Some(row), Some(col)) = (name, number("row"), number("col")) {
            places.insert(name, (row, col));
        }
    }
    places
}
