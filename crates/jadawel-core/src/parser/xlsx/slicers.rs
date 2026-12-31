// SPDX-License-Identifier: MPL-2.0
//! The slicers of pivot tables. Those of tables stay as they are in the file.
use super::*;
use crate::keep::{child, elements};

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
    let part = |rel: &RelEntry, kind: &str, dir: &str| {
        let fits = !rel.external && rel.rel_type.ends_with(kind);
        fits.then(|| resolve_ooxml_target(dir, &rel.target).ok())
            .flatten()
    };
    let mut caches = Vec::new();
    for rel in book.values() {
        let Some(path) = part(rel, "/slicerCache", "xl") else {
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
            .filter_map(|rel| part(rel, "/slicer", dir))
            .collect();
        if lists.is_empty() {
            continue;
        }
        lists.sort();
        let drawing = rels.values().find_map(|rel| part(rel, "/drawing", dir));
        let drawing = drawing.and_then(|path| zip.read_utf8(&path).ok().flatten());
        let places = drawing.map(|xml| anchors(&xml)).unwrap_or_default();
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
                let place = places.get(name).copied().unwrap_or_default();
                let cache = node.attribute("cache");
                let own = all
                    .iter()
                    .find(|(_, doc)| doc.root_element().attribute("name") == cache);
                if let Some((path, doc)) = own {
                    wb.read_slicer(sheet, node, place, (path, doc.root_element()), numbers);
                }
            }
        }
    }
    wb.unread_slicers = count != wb.read_slicers.len();
    let targets = wb.sheets.iter().flat_map(|sheet| sheet.summaries.values());
    debug!(
        slicers = wb.read_slicers.len(),
        slicer_targets = targets.filter(|pivot| !pivot.slicers.is_empty()).count(),
        "read slicers of pivot tables"
    );
}

/// The cells under the slicers of a drawing, by their names.
fn anchors(xml: &str) -> HashMap<String, (u32, u32)> {
    let mut places = HashMap::new();
    let Ok(doc) = Document::parse(xml) else {
        return places;
    };
    for anchor in elements(doc.root_element()) {
        let mut inner = anchor.descendants();
        let slicer = inner.find(|node| {
            let name = node.tag_name();
            name.name() == "slicer" && name.namespace().is_some_and(|ns| ns.contains("/drawing/"))
        });
        let name = slicer.and_then(|node| node.attribute("name"));
        let from = child(anchor, "from");
        let number = |tag: &str| {
            let text = child(from?, tag)?.text()?;
            text.trim().parse::<u32>().ok()
        };
        if let (Some(name), Some(row), Some(col)) = (name, number("row"), number("col")) {
            places.insert(name.to_owned(), (row, col));
        }
    }
    places
}
