// SPDX-License-Identifier: MPL-2.0
//! Display the cached pictures only. The original package owns the controls,
//! objects and their links. Neither the object nor its code is opened here.
use super::*;

fn target(dir: &str, rels: &HashMap<String, RelEntry>, id: &str, kind: &str) -> Option<String> {
    let rel = rels.get(id)?;
    if rel.external || !rel.rel_type.ends_with(kind) {
        return None;
    }
    resolve_ooxml_target(dir, &rel.target).ok()
}

fn legacy_anchor(text: &str) -> Option<DrawingAnchor> {
    let mut fields = text.split(',').map(|v| v.trim().parse::<u32>().ok());
    let mut values = [0; 8];
    for value in &mut values {
        *value = fields.next()??;
    }
    let [from_col, x, from_row, y, to_col, dx, to_row, dy] = values;
    Some(
        DrawingAnchor {
            from_col,
            from_row,
            to_col,
            to_row,
            from_offset: (x as f32, y as f32),
            to_offset: (dx as f32, dy as f32),
            ..Default::default()
        }
        .clamped(),
    )
}

pub(super) fn read(
    root: Node<'_, '_>,
    dir: &str,
    rels: &HashMap<String, RelEntry>,
    zip: &mut SafeZip,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
    sheet: &mut Sheet,
) {
    let mut names = HashMap::new();
    let mut shown = HashSet::new();
    let before = sheet.images.len();
    let sections = root.children().filter(|n| {
        matches!(
            n.tag_name().name(),
            "oleObjects" | "controls" | "AlternateContent"
        )
    });
    for object in sections
        .flat_map(|n| n.descendants())
        .filter(|n| n.has_tag_name("control") || n.has_tag_name("oleObject"))
    {
        let Some(shape) = object.attribute("shapeId") else {
            continue;
        };
        let name = object
            .attribute("name")
            .or_else(|| object.attribute("progId"))
            .unwrap_or(shape);
        names.insert(shape, name);
        let Some(props) = object
            .children()
            .find(|n| n.has_tag_name("objectPr") || n.has_tag_name("controlPr"))
        else {
            continue;
        };
        let Some(anchor) = props.children().find(|n| n.has_tag_name("anchor")) else {
            continue;
        };
        let Some(path) = attr_any_ns(props, "id").and_then(|id| target(dir, rels, id, "/image"))
        else {
            continue;
        };
        if shown.contains(shape) {
            continue;
        }
        let Some(data) = preserved.read(zip, &path, limits) else {
            continue;
        };
        shown.insert(shape);
        sheet.images.push(ImagePlaceholder {
            name: name.to_owned(),
            description: props.attribute("altText").map(String::from),
            target_part: Some(path),
            anchor: parse_drawing_anchor(anchor),
            picture: Some(crate::picture::Picture::new(data.bytes)),
            is_hidden: false,
        });
    }
    let legacy = root.children().find(|n| n.has_tag_name("legacyDrawing"));
    let path = legacy
        .and_then(|n| attr_any_ns(n, "id"))
        .and_then(|id| target(dir, rels, id, "/vmlDrawing"));
    if let Some(path) = path {
        legacy_pictures(&path, zip, preserved, limits, sheet, &names, &shown);
    }
    trace!(
        count = sheet.images.len() - before,
        "read embedded previews"
    );
}

fn legacy_pictures(
    path: &str,
    zip: &mut SafeZip,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
    sheet: &mut Sheet,
    names: &HashMap<&str, &str>,
    shown: &HashSet<&str>,
) {
    let Some(links) = preserved
        .read(zip, &rels_path_of(path), limits)
        .and_then(|c| c.text)
    else {
        return;
    };
    let Ok(rels) = parse_rels(&links, limits) else {
        return;
    };
    let Some(xml) = preserved.read(zip, path, limits).and_then(|c| c.text) else {
        return;
    };
    let Ok(doc) = parse_xml_safe(path, &xml, limits) else {
        return;
    };
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    for shape in doc.descendants().filter(|n| n.has_tag_name("shape")) {
        let id = attr_any_ns(shape, "spid")
            .or_else(|| shape.attribute("id"))
            .unwrap_or_default();
        let key = id.strip_prefix("_x0000_s").unwrap_or(id);
        if shown.contains(key) {
            continue;
        }
        let Some(image) = shape.children().find(|n| n.has_tag_name("imagedata")) else {
            continue;
        };
        let link = attr_any_ns(image, "relid").or_else(|| attr_any_ns(image, "id"));
        let Some(part) = link.and_then(|id| target(dir, &rels, id, "/image")) else {
            continue;
        };
        let anchor = shape
            .children()
            .find(|n| n.has_tag_name("ClientData"))
            .and_then(|n| n.children().find(|a| a.has_tag_name("Anchor")))
            .and_then(|n| legacy_anchor(n.text()?));
        let Some(anchor) = anchor else { continue };
        let Some(data) = preserved.read(zip, &part, limits) else {
            continue;
        };
        sheet.images.push(ImagePlaceholder {
            name: names
                .get(key)
                .copied()
                .or_else(|| shape.attribute("id"))
                .unwrap_or(key)
                .to_owned(),
            description: shape
                .attribute("alt")
                .or_else(|| attr_any_ns(image, "title"))
                .map(String::from),
            target_part: Some(part),
            anchor,
            picture: Some(crate::picture::Picture::new(data.bytes)),
            is_hidden: shape
                .attribute("style")
                .is_some_and(|s| s.contains("visibility:hidden")),
        });
    }
}
