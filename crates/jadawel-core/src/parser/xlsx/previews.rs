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
    let mut groups = HashMap::new();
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
        if let Some(path) =
            attr_any_ns(object, "id").and_then(|id| target(dir, rels, id, "/ctrlProp"))
        {
            let xml = preserved
                .read(zip, &path, limits)
                .and_then(|part| part.text);
            if let Some(doc) = xml
                .as_deref()
                .and_then(|xml| parse_xml_safe(&path, xml, limits).ok())
            {
                let data = doc.root_element();
                if data.has_tag_name("formControlPr") {
                    let anchor = parse_drawing_anchor(anchor);
                    let at = (anchor.from_row, anchor.from_col);
                    add_control(sheet, &mut groups, anchor, data, name);
                    if sheet.controls.contains_key(&at) {
                        shown.insert(shape);
                        continue;
                    }
                }
            }
        }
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
            ods_frame: None,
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
        if let Some(xml) = preserved
            .read(zip, &path, limits)
            .and_then(|part| part.text)
        {
            if let Ok(doc) = parse_xml_safe(&path, &xml, limits) {
                read_controls(doc.root_element(), sheet);
            }
        }
        legacy_pictures(&path, zip, preserved, limits, sheet, &names, &shown);
    }
    if let Some(path) = root
        .children()
        .find(|n| n.has_tag_name("legacyDrawingHF"))
        .and_then(|n| attr_any_ns(n, "id"))
        .and_then(|id| target(dir, rels, id, "/vmlDrawing"))
    {
        margin_pictures(&path, zip, preserved, limits, sheet);
    }
    trace!(
        margin_pictures = sheet.page_parts.pictures.len(),
        count = sheet.images.len() - before,
        "read embedded previews"
    );
}

fn read_controls(root: Node<'_, '_>, sheet: &mut Sheet) {
    let mut groups = HashMap::new();
    for data in root.descendants().filter(|n| n.has_tag_name("ClientData")) {
        let field = |name: &str| {
            data.children()
                .find(|n| n.has_tag_name(name))
                .and_then(|n| n.text())
                .map(str::trim)
        };
        let Some(anchor) = field("Anchor").and_then(legacy_anchor) else {
            continue;
        };
        let caption = data
            .parent()
            .and_then(|p| p.children().find(|n| n.has_tag_name("textbox")))
            .map(|n| {
                n.descendants()
                    .filter(|n| n.is_text())
                    .filter_map(|n| n.text())
                    .collect::<String>()
            })
            .unwrap_or_default();
        add_control(sheet, &mut groups, anchor, data, &caption);
    }
}

fn add_control(
    sheet: &mut Sheet,
    groups: &mut HashMap<String, i64>,
    anchor: DrawingAnchor,
    data: Node<'_, '_>,
    caption: &str,
) {
    use crate::controls::{Control, Kind};
    let field = |name: &str| {
        let mut attr = name.to_owned();
        attr[..1].make_ascii_lowercase();
        data.attribute(attr.as_str())
            .or_else(|| {
                data.children()
                    .find(|n| n.has_tag_name(name))
                    .and_then(|n| n.text())
            })
            .map(str::trim)
    };
    let Some(link) = field("FmlaLink") else {
        return;
    };
    let number = |key, default| {
        field(key)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(default)
    };
    // VML ClientData uses ObjectType, while formControlPr uses objectType.
    let kind = match data.attribute("ObjectType").or_else(|| field("ObjectType")) {
        Some("Checkbox") => Kind::Check,
        Some("Radio") => {
            let index = groups.entry(link.to_owned()).or_insert(0);
            *index += 1;
            Kind::Radio(*index)
        }
        Some("Spin") => {
            let min = number("Min", 0);
            Kind::Spin(min, number("Max", 100).max(min), number("Inc", 1).max(1))
        }
        Some("Drop" | "List") => {
            let Some(range) = field("FmlaRange") else {
                return;
            };
            Kind::List(range.into())
        }
        _ => return,
    };
    let at = (anchor.from_row, anchor.from_col);
    sheet.max_row = sheet.max_row.max(at.0);
    sheet.max_col = sheet.max_col.max(at.1);
    sheet.controls.insert(
        at,
        Control {
            link: link.into(),
            caption: caption.into(),
            kind,
        },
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
    let Some((xml, rels)) = vml_parts(path, zip, preserved, limits) else {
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
            ods_frame: None,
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

fn vml_parts(
    path: &str,
    zip: &mut SafeZip,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
) -> Option<(Arc<str>, HashMap<String, RelEntry>)> {
    let links = preserved.read(zip, &rels_path_of(path), limits)?.text?;
    let rels = parse_rels(&links, limits).ok()?;
    Some((preserved.read(zip, path, limits)?.text?, rels))
}

fn points(style: &str, key: &str) -> Option<f32> {
    let value = style
        .split(';')
        .filter_map(|item| item.split_once(':'))
        .find(|(name, _)| name.trim() == key)?
        .1
        .trim();
    let (number, factor) = [
        ("pt", 1.),
        ("px", 0.75),
        ("in", 72.),
        ("cm", 72. / 2.54),
        ("mm", 72. / 25.4),
    ]
    .into_iter()
    .find_map(|(unit, factor)| Some((value.strip_suffix(unit)?, factor)))
    .unwrap_or((value, 0.75));
    let length = number.trim().parse::<f32>().ok()? * factor;
    (length.is_finite() && length > 0.).then_some(length)
}

fn margin_pictures(
    path: &str,
    zip: &mut SafeZip,
    preserved: &mut PreservedParts,
    limits: &SecurityLimits,
    sheet: &mut Sheet,
) {
    let Some((xml, rels)) = vml_parts(path, zip, preserved, limits) else {
        return;
    };
    let Ok(doc) = parse_xml_safe(path, &xml, limits) else {
        return;
    };
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    for shape in doc.descendants().filter(|n| n.has_tag_name("shape")) {
        let Some(id) = shape.attribute("id") else {
            continue;
        };
        let id = id.to_ascii_uppercase();
        let Some((slot, variant)) = id.split_at_checked(2) else {
            continue;
        };
        if !matches!(slot, "LH" | "CH" | "RH" | "LF" | "CF" | "RF")
            || !matches!(variant, "" | "FIRST" | "EVEN")
        {
            continue;
        }
        let style = shape.attribute("style").unwrap_or_default();
        let (Some(width), Some(height)) = (points(style, "width"), points(style, "height")) else {
            continue;
        };
        let Some(image) = shape.children().find(|n| n.has_tag_name("imagedata")) else {
            continue;
        };
        let link = attr_any_ns(image, "relid").or_else(|| attr_any_ns(image, "id"));
        let Some(part) = link.and_then(|id| target(dir, &rels, id, "/image")) else {
            continue;
        };
        let Some(data) = preserved.read(zip, &part, limits) else {
            continue;
        };
        sheet.page_parts.pictures.insert(
            id,
            crate::page_setup::MarginPicture {
                picture: crate::picture::Picture::new(data.bytes),
                width,
                height,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::points;

    #[test]
    fn vml_dimensions_use_paper_points_and_reject_bad_sizes() {
        assert_eq!(
            points("position:absolute; width: 96px; height:1in", "width"),
            Some(72.)
        );
        assert_eq!(points("height:1in", "height"), Some(72.));
        assert_eq!(points("height:12.5pt", "height"), Some(12.5));
        for bad in [
            "width:0",
            "width:-9pt",
            "width:NaN",
            "width:inf",
            "width:30%",
            "height:42pt",
        ] {
            assert_eq!(points(bad, "width"), None);
        }
    }
}
