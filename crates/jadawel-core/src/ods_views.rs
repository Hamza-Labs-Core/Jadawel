// SPDX-License-Identifier: MPL-2.0
//! Named views in the settings of an open document. The format has no place of its own for
//! them, so they are there in the words of a workbook. Other programs pass over them.
use roxmltree::Node;

use crate::custom_view::{is_place, CustomView, MAX_CUSTOM_VIEWS};
use crate::keep::{child, elements, Edits, MAIN};
use crate::model::Workbook;
use crate::security::{parse_xml_safe, SecurityLimits};
use crate::table_xml::{escape_xml_attr, escape_xml_text};

const CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
const SET: &str = "jadawel:named-views";
const OWN: &str = "urn:jadawel:named-views";

/// The views of the workbook and of its sheets, and whether some of what they say is lost.
/// Without views the text is empty.
pub(crate) fn write(wb: &Workbook) -> (String, bool) {
    let mut lost = wb.sheets.iter().any(|sheet| sheet.lost_views);
    let views = wb.custom_views();
    if views.is_empty() && wb.sheets.iter().all(|sheet| sheet.named_views().is_empty()) {
        return (String::new(), lost);
    }
    let mut xml = String::new();
    for view in views {
        let mut sheets = wb.sheets.iter();
        let open = sheets.position(|sheet| sheet.views.open_in.contains(&view.guid));
        xml += &view.xml(&open.map_or_else(String::new, |open| open.to_string()));
    }
    let mut xml = format!(r#"<customWorkbookViews xmlns="{MAIN}">{xml}</customWorkbookViews>"#);
    for sheet in &wb.sheets {
        // The colors of a filter are formats of a workbook.
        lost |= views.iter().any(|view| sheet.view_has_colors(view));
        let mut own = sheet.views_xml(views);
        if !own.is_empty() {
            own = own.replacen('>', &format!(r#" xmlns="{MAIN}">"#), 1);
            // Their names are explained around them in the workbook.
            let mut names = String::new();
            for (name, uri) in &sheet.filter_parts.headers {
                if name.starts_with("xmlns:") {
                    names += &format!(r#" {name}="{}""#, escape_xml_attr(uri));
                }
            }
            own = format!("<own{names}>{own}</own>");
            if parse_xml_safe("named views", &own, &SecurityLimits::default()).is_err() {
                lost = true;
                own.clear();
            }
        }
        for (name, text) in &sheet.local_names {
            if is_place(&name.to_lowercase()) {
                let name = escape_xml_attr(name);
                own += &format!(r#"<place name="{name}">{}</place>"#, escape_xml_text(text));
            }
        }
        own += &sheet.named_views_xml();
        if !own.is_empty() {
            let name = escape_xml_attr(&sheet.name);
            xml += &format!(r#"<sheet name="{name}">{own}</sheet>"#);
        }
    }
    (format!(r#"<views xmlns="{OWN}">{xml}</views>"#), lost)
}

/// The settings for the views. Without views there are none.
pub(crate) fn settings(wb: &Workbook) -> String {
    let (views, _) = write(wb);
    if views.is_empty() {
        return views;
    }
    let sheets = wb.sheets.iter().map(|sheet| sheet.named_views().len());
    tracing::debug!(
        custom_views = wb.custom_views().len(),
        sheet_views = sheets.sum::<usize>(),
        "wrote named views into an open document"
    );
    format!(
        r#"<config:config-item-set xmlns:config="{CONFIG}" config:name="{SET}"><config:config-item config:name="Views" config:type="string">{}</config:config-item></config:config-item-set>"#,
        escape_xml_text(&views)
    )
}

fn is_own(node: &Node<'_, '_>) -> bool {
    node.tag_name().name() == "config-item-set" && node.attribute((CONFIG, "name")) == Some(SET)
}

/// Put the views into the settings of a document, instead of those that are there.
pub(crate) fn put(wb: &Workbook, xml: String) -> crate::Result<String> {
    let new = settings(wb);
    let doc = parse_xml_safe("settings.xml", &xml, &SecurityLimits::default())?;
    let mut nodes = doc.descendants();
    let Some(root) = nodes.find(|node| node.tag_name().name() == "settings") else {
        return Ok(xml.clone());
    };
    let mut edits = Edits::new(doc.input_text());
    for old in elements(root).filter(is_own) {
        edits.remove(old);
    }
    edits.append(root, &new);
    Ok(edits.finish())
}

/// Read the views once all sheets are there.
pub(crate) fn read(wb: &mut Workbook, settings: Node<'_, '_>, limits: &SecurityLimits) {
    let Some(set) = settings.descendants().find(is_own) else {
        return;
    };
    let text = child(set, "config-item").and_then(|item| item.text());
    let doc = text.and_then(|text| parse_xml_safe("named views", text, limits).ok());
    let Some(doc) = doc else {
        return;
    };
    let mut open = Vec::new();
    for part in elements(doc.root_element()) {
        match part.tag_name().name() {
            "customWorkbookViews" => {
                for node in elements(part) {
                    let is_new = |view: &CustomView| {
                        let mut all = wb.custom_views.iter();
                        !all.any(|other| other.guid == view.guid)
                    };
                    let view = CustomView::read(node).filter(is_new);
                    let Some(view) = view.filter(|_| wb.custom_views.len() < MAX_CUSTOM_VIEWS)
                    else {
                        continue;
                    };
                    let place = node.attribute("activeSheetId");
                    let place = place.and_then(|place| place.parse::<usize>().ok());
                    open.extend(place.map(|place| (place, view.guid.clone())));
                    wb.custom_views.push(view);
                }
            }
            "sheet" => {
                let name = part.attribute("name").unwrap_or_default();
                let Some(sheet) = wb.sheets.iter_mut().find(|sheet| sheet.name == name) else {
                    continue;
                };
                for node in elements(part) {
                    match node.tag_name().name() {
                        "own" => {
                            for list in elements(node) {
                                sheet.views.read(list);
                            }
                        }
                        "place" => {
                            let name = node.attribute("name").unwrap_or_default();
                            let lower = name.to_lowercase();
                            if is_place(&lower) {
                                let text = node.text().unwrap_or_default();
                                sheet.local_names.insert(name.to_owned(), text.to_owned());
                                sheet.hidden_names.insert(lower);
                            }
                        }
                        "namedSheetViews" => {
                            sheet.read_named_views(node);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    for (place, guid) in open {
        if let Some(sheet) = wb.sheets.get_mut(place) {
            sheet.views.open_in.insert(guid);
        }
    }
    let sheets = wb.sheets.iter().map(|sheet| sheet.named_views().len());
    tracing::debug!(
        custom_views = wb.custom_views.len(),
        sheet_views = sheets.sum::<usize>(),
        "read named views from an open document"
    );
}
