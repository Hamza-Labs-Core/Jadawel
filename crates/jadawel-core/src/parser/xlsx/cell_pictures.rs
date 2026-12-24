// SPDX-License-Identifier: MPL-2.0
//! Pictures that are the content of a cell. The cell has a number, which leads over a few
//! lists to the file of the picture.
use super::*;
use crate::picture::{CellPicture, CellPictures, Picture};

fn named<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.descendants()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

fn number(node: Node<'_, '_>, name: &str) -> Option<usize> {
    node.attribute(name)?.trim().parse().ok()
}

/// What the numbers of cells stand for. Those of other things than pictures, and of pictures
/// that are not in the file, are left out.
pub(super) fn read(
    zip: &mut SafeZip,
    links: &HashMap<String, RelEntry>,
    metadata: Node<'_, '_>,
    limits: &SecurityLimits,
) -> Option<CellPictures> {
    let part = |kind: &str| {
        let link = links.values().find(|link| {
            let last = link.rel_type.rsplit('/').next().unwrap_or_default();
            !link.external && last.eq_ignore_ascii_case(kind)
        })?;
        resolve_ooxml_target("xl", &link.target).ok()
    };
    let (values, shapes, files) = (
        part("rdRichValue")?,
        part("rdRichValueStructure")?,
        part("richValueRel")?,
    );
    let mut text = |path: &str| zip.read_utf8(path).ok().flatten();
    let (values_xml, shapes_xml, files_xml) = (text(&values)?, text(&shapes)?, text(&files)?);
    let values = parse_xml_safe(&values, &values_xml, limits).ok()?;
    let shapes = parse_xml_safe(&shapes, &shapes_xml, limits).ok()?;
    let file_links = load_part_rels(zip, &files, limits).ok()?;
    let files_doc = parse_xml_safe(&files, &files_xml, limits).ok()?;
    let base = files.rsplit_once('/').map_or("", |(dir, _)| dir);
    let files: Vec<Option<String>> = named(files_doc.root_element(), "rel")
        .map(|rel| {
            let link = file_links.get(attr_any_ns(rel, "id")?)?;
            let is_ours = !link.external;
            is_ours.then(|| resolve_ooxml_target(base, &link.target).ok())?
        })
        .collect();

    // Where the number of the file and the description are in a value of each kind.
    let shapes: Vec<Option<(usize, Option<usize>)>> = named(shapes.root_element(), "s")
        .map(|shape| {
            (shape.attribute("t") == Some("_localImage")).then_some(())?;
            let place = |name: &str| {
                named(shape, "k").position(|key| {
                    let key = key.attribute("n").unwrap_or_default();
                    key.rsplit(':').next() == Some(name)
                })
            };
            Some((place("LocalImageIdentifier")?, place("Text")))
        })
        .collect();
    let values: Vec<Option<(usize, Option<String>)>> = named(values.root_element(), "rv")
        .map(|value| {
            let &(file, description) = shapes.get(number(value, "s")?)?.as_ref()?;
            let texts: Vec<_> = named(value, "v").map(|v| v.text().unwrap_or("")).collect();
            let description = description.and_then(|at| texts.get(at));
            let description = description.map(|text| from_file(text).into_owned());
            let file = texts.get(file)?.trim().parse().ok()?;
            Some((file, description.filter(|text| !text.trim().is_empty())))
        })
        .collect();

    // A number of a cell says which kind of metadata it is, and where in the list of it.
    let kinds: Vec<_> = named(metadata, "metadataType").collect();
    let list = named(metadata, "futureMetadata")
        .find(|list| list.attribute("name") == Some("XLRICHVALUE"))?;
    let blocks: Vec<Option<usize>> = named(list, "bk")
        .map(|block| number(named(block, "rvb").next()?, "i"))
        .collect();
    // They do not take away from what charts may need.
    let mut parts = PreservedParts::default();
    let mut found = CellPictures::new();
    let cells = named(metadata, "valueMetadata").flat_map(|list| named(list, "bk"));
    for (index, block) in (1u32..).zip(cells) {
        let picture = named(block, "rc").find_map(|record| {
            let kind = kinds.get(number(record, "t")?.checked_sub(1)?)?;
            (kind.attribute("name") == Some("XLRICHVALUE")).then_some(())?;
            let value = (*blocks.get(number(record, "v")?)?)?;
            let (file, description) = values.get(value)?.as_ref()?;
            let file = files.get(*file)?.as_ref()?;
            Some(CellPicture {
                index,
                picture: Picture::new(parts.read(zip, file, limits)?.bytes),
                description: description.clone(),
            })
        });
        if let Some(picture) = picture {
            found.insert(index, Arc::new(picture));
        }
    }
    Some(found)
}
