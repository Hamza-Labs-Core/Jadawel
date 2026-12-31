// SPDX-License-Identifier: MPL-2.0
//! The scripts of queries, in a part of this program's own. Other programs leave it alone.
use super::{Parts, BOOK, R};
use crate::edit::queries::SCRIPTS;
use crate::keep::xml::escape;
use crate::model::Workbook;
use crate::table_xml::escape_xml_text;
use roxmltree::Document;

pub(super) fn are_needed(wb: &Workbook) -> bool {
    wb.has_scripts || wb.sheets.iter().any(|sheet| sheet.script().is_some())
}

pub(super) fn write(wb: &Workbook, parts: &mut Parts<'_>) -> Option<()> {
    let mut known = None;
    for link in parts.links(BOOK) {
        let Some(path) = link.part.clone().filter(|_| link.is("customXml")) else {
            continue;
        };
        let is_own = parts.text(&path).is_some_and(|xml| {
            Document::parse(&xml).is_ok_and(|doc| {
                let name = doc.root_element().tag_name();
                name.namespace() == Some(SCRIPTS)
            })
        });
        if is_own {
            known = Some((link.id.clone(), path));
            break;
        }
    }
    let mut body = String::new();
    let mut count = 0;
    for sheet in &wb.sheets {
        if let Some(script) = sheet.script() {
            count += 1;
            body.push_str(&format!(
                r#"<query sheet="{}" xml:space="preserve">{}</query>"#,
                escape(&sheet.name),
                escape_xml_text(&script)
            ));
        }
    }
    match (known, body.is_empty()) {
        (Some((id, path)), true) => {
            parts.unlink(BOOK, &id)?;
            parts.remove(&path)?;
        }
        (None, true) => {}
        (known, false) => {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<queries xmlns="{SCRIPTS}">{body}</queries>"#
            );
            let path = match known {
                Some((_, path)) => path,
                None => parts.free("customXml/item", "xml")?,
            };
            parts.add(&path, "application/xml", xml)?;
            parts.link(BOOK, &format!("{R}/customXml"), &path)?;
        }
    }
    tracing::debug!(scripts = count, "wrote query scripts");
    Some(())
}
