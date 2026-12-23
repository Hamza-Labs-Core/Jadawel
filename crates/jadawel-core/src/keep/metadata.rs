// SPDX-License-Identifier: MPL-2.0
//! What the file says about its cells, with the mark of formulas that fill the cells they
//! need.
use roxmltree::Document;

use super::xml::{adopt, child, elements, place, Edits};
use super::MAIN;

const ORDER: [&str; 7] = [
    "metadataTypes",
    "metadataStrings",
    "mdxMetadata",
    "futureMetadata",
    "cellMetadata",
    "valueMetadata",
    "extLst",
];
const SPILLS: &str = "XLDAPR";
const TYPE: &str = r#"<metadataType name="XLDAPR" minSupportedVersion="120000" copy="1" pasteAll="1" pasteValues="1" merge="1" splitFirst="1" rowColShift="1" clearFormats="1" clearComments="1" assign="1" coerce="1" cellMeta="1"/>"#;
const DYNAMIC: &str = r#"<bk><extLst><ext uri="{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}"><xda:dynamicArrayProperties xmlns:xda="http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray" fDynamic="1" fCollapsed="0"/></ext></extLst></bk>"#;

/// The number that the mark has in the file, and the new XML if it was not there. `None` if
/// the file has no metadata that can be read.
pub(super) fn extend(xml: &str) -> Option<(Option<String>, usize)> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    if root.tag_name().namespace() != Some(MAIN) || root.tag_name().name() != "metadata" {
        return None;
    }
    let list = |name| child(root, name).into_iter().flat_map(elements);
    let kinds = list("metadataTypes").count();
    let kind = list("metadataTypes").position(|n| n.attribute("name") == Some(SPILLS));
    let cells = list("cellMetadata").count();
    if let Some(kind) = kind {
        let number = (kind + 1).to_string();
        let known = list("cellMetadata").position(|block| {
            let mut records = elements(block);
            let first = records.next().and_then(|record| record.attribute("t"));
            first == Some(&*number) && records.next().is_none()
        });
        if let Some(known) = known {
            return Some((None, known + 1));
        }
    }

    let is_future = |n: &roxmltree::Node<'_, '_>| {
        n.tag_name().name() == "futureMetadata" && n.attribute("name") == Some(SPILLS)
    };
    let future = elements(root).find(is_future);
    let blocks = future.map_or(0, |node| elements(node).count());
    let record = format!(
        "<bk><rc t=\"{}\" v=\"{blocks}\"/></bk>",
        kind.unwrap_or(kinds) + 1
    );
    let types = child(root, "metadataTypes");
    let marks = child(root, "cellMetadata");
    let mut edits = Edits::new(xml);
    for (name, attributes, node, count, item) in [
        ("metadataTypes", "", types, kinds, TYPE),
        (
            "futureMetadata",
            " name=\"XLDAPR\"",
            future,
            blocks,
            DYNAMIC,
        ),
        ("cellMetadata", "", marks, cells, &*record),
    ] {
        if name == "metadataTypes" && kind.is_some() {
            continue;
        }
        let count = (count + 1).to_string();
        if let Some(node) = node {
            edits.append(node, &adopt(item, root));
            edits.attribute(node, "count", Some(&count));
        } else {
            let at = place(root, &ORDER, name);
            let list = format!("<{name}{attributes} count=\"{count}\">{item}</{name}>");
            edits.replace(at..at, adopt(&list, root));
        }
    }
    Some((Some(edits.finish()), cells + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_is_found_or_added_behind_the_others() {
        let rich = format!(
            r#"<metadata xmlns="{MAIN}"><metadataTypes count="1"><metadataType name="XLRICHVALUE"/></metadataTypes><futureMetadata name="XLRICHVALUE" count="1"><bk/></futureMetadata><valueMetadata count="1"><bk><rc t="1" v="0"/></bk></valueMetadata></metadata>"#
        );
        let (xml, mark) = extend(&rich).unwrap();
        let xml = xml.unwrap();
        assert_eq!(mark, 1);
        assert!(xml.contains(r#"</futureMetadata><futureMetadata name="XLDAPR" count="1">"#));
        let cells =
            r#"<cellMetadata count="1"><bk><rc t="2" v="0"/></bk></cellMetadata><valueMetadata"#;
        assert!(xml.contains(cells), "{xml}");
        assert!(xml.contains(r#"<metadataTypes count="2">"#));
        assert_eq!(extend(&xml), Some((None, 1)));

        let empty = format!(r#"<x:metadata xmlns:x="{MAIN}"></x:metadata>"#);
        let (xml, mark) = extend(&empty).unwrap();
        assert_eq!(mark, 1);
        assert_eq!(extend(&xml.unwrap()), Some((None, 1)));

        let cube = format!(
            r#"<metadata xmlns="{MAIN}"><metadataTypes><metadataType name="XLMDX"/><metadataType name="XLDAPR"/></metadataTypes><cellMetadata><bk><rc t="1" v="0"/></bk></cellMetadata></metadata>"#
        );
        let (xml, mark) = extend(&cube).unwrap();
        assert_eq!(mark, 2);
        assert_eq!(extend(&xml.unwrap()), Some((None, 2)));
        assert_eq!(extend("<other/>"), None);
        assert_eq!(extend(""), None);
    }
}
