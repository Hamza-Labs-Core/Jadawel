// SPDX-License-Identifier: MPL-2.0
//! The named views of single sheets. Those of a sheet that did not change stay as they are.
use super::{with_child, Parts};
use crate::keep::sheet::ORDER;
use crate::keep::xml::{child, escape, tag_name, Edits};
use crate::model::{Sheet, Workbook};
use crate::named_view::UID;
use crate::page_setup::area_text;
use roxmltree::Document;

const LINK: &str = "http://schemas.microsoft.com/office/2019/04/relationships/namedSheetView";
const TYPE: &str = "application/vnd.ms-excel.namedsheetviews+xml";
const MARKUP: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

fn is_written(wb: &Workbook, sheet: &Sheet) -> bool {
    // A new sheet has its views only in the model.
    let is_new = wb.source.is_none() || sheet.kept.is_none() || sheet.copied.is_some();
    // The filter that a save made for them cannot stay beside a new filter or a new table.
    let is_past = sheet.made_filter.is_some() && sheet.made_filter != sheet.filter_to_make();
    sheet.named_views_changed
        || is_past
        || (!sheet.named_views().is_empty() && (is_new || sheet.moved))
}

pub(super) fn are_needed(wb: &Workbook) -> bool {
    wb.sheets.iter().any(|sheet| is_written(wb, sheet))
}

pub(super) fn write(wb: &Workbook, parts: &mut Parts<'_>) -> Option<()> {
    let sheets = parts.sheets()?;
    let mut views = 0_usize;
    for (at, (sheet, (_, path))) in wb.sheets.iter().zip(&sheets).enumerate() {
        if !is_written(wb, sheet) {
            continue;
        }
        for link in parts.links(path) {
            if !link.is("namedSheetView") {
                continue;
            }
            parts.unlink(path, &link.id)?;
            let Some(part) = link.part.filter(|part| parts.has(part)) else {
                continue;
            };
            // A copied sheet can point to the views of the first one.
            let mut others = sheets.iter().enumerate().filter(|(other, _)| *other != at);
            let is_shared = others.any(|(_, (_, other))| {
                let links = parts.links(other);
                let mut links = links.iter().filter_map(|link| link.part.as_deref());
                links.any(|other| other.eq_ignore_ascii_case(&part))
            });
            if !is_shared {
                parts.remove(&part)?;
            }
        }
        let (id, is_known) = sheet.filter_id();
        let made = sheet.filter_to_make();
        if sheet.auto_filter.is_none() && (made.is_some() || sheet.made_filter.is_some()) {
            let own = made.map(|range| format!(r#"<autoFilter ref="{}"/>"#, area_text(&[range])));
            let new = own.unwrap_or_default();
            let own = with_child(&parts.text(path)?, &ORDER, "autoFilter", &new)?;
            parts.put(path, with_id(&own, &id)?);
        }
        let xml = sheet.named_views_xml();
        if xml.is_empty() {
            continue;
        }
        views += sheet.named_views().len();
        let part = parts.free("xl/namedSheetViews/namedSheetView", "xml")?;
        parts.add(&part, TYPE, xml)?;
        parts.link(path, LINK, &part)?;
        if !is_known && sheet.auto_filter.is_some() {
            let own = parts.text(path)?;
            parts.put(path, with_id(&own, &id)?);
        }
    }
    tracing::debug!(sheet_views = views, "wrote the named views of sheets");
    Some(())
}

/// Excel knows by its identity which filter a view is about.
fn with_id(xml: &str, id: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let Some(filter) = child(root, "autoFilter") else {
        return Some(xml.to_owned());
    };
    let mut edits = Edits::new(xml);
    let mut names = String::new();
    let prefix = match root.lookup_prefix(UID) {
        Some(prefix) => prefix.to_owned(),
        None => {
            names += &format!(r#" xmlns:xr="{UID}""#);
            // Older programs must know that they can pass over it.
            match root.attribute_node((MARKUP, "Ignorable")) {
                Some(old) => {
                    let list = format!("{} xr", old.value());
                    edits.replace(old.range_value(), escape(&list));
                }
                None => match root.lookup_prefix(MARKUP) {
                    Some(prefix) => names += &format!(r#" {prefix}:Ignorable="xr""#),
                    None => names += &format!(r#" xmlns:mc="{MARKUP}" mc:Ignorable="xr""#),
                },
            }
            "xr".to_owned()
        }
    };
    if !names.is_empty() {
        let start = root.range().start + 1;
        let at = start + tag_name(&xml[start..]).len();
        edits.replace(at..at, names);
    }
    edits.attribute(filter, &format!("{prefix}:uid"), Some(id));
    Some(edits.finish())
}
