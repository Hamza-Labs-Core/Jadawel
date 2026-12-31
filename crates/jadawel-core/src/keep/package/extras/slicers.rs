// SPDX-License-Identifier: MPL-2.0
//! Slicers of pivot tables: their choice, their cards and the links to them.
use super::{appended, with_child, Parts, BOOK, R};
use crate::keep::xml::{child, elements, escape, Edits};
use crate::keep::{sheet, workbook};
use crate::model::{format_cell_ref, PivotSummary, Workbook};
use crate::pivot_show::{arranged, item_value, key};
use crate::slicer::Slicer;
use roxmltree::Document;
use std::collections::HashSet;

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const CACHE: &str = "http://schemas.microsoft.com/office/2007/relationships/slicerCache";
const CARD: &str = "http://schemas.microsoft.com/office/2007/relationships/slicer";
const CACHE_TYPE: &str = "application/vnd.ms-excel.slicerCache+xml";
const CARD_TYPE: &str = "application/vnd.ms-excel.slicer+xml";
const DRAWING_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const DRAWING: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const ART: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const FRAME: &str = "http://schemas.microsoft.com/office/drawing/2010/slicer";
const CHOICE: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
/// The extensions of the workbook, of a sheet and of a pivot cache.
const IN_BOOK: &str = "{BBE1A952-AA13-448e-AADC-164F8A28A991}";
const IN_SHEET: &str = "{A8765BA9-456A-4dab-B4F3-ACF838C121DE}";
const IN_CACHE: &str = "{725AE2AE-9491-48be-B2B4-4EB974FC3084}";

fn gone(wb: &Workbook) -> Vec<&String> {
    let all = wb.sheets.iter().flat_map(|sheet| &sheet.slicers);
    let here: HashSet<&str> = all
        .filter(|own| !wb.sliced_by(own.id).is_empty())
        .map(|own| own.name.as_str())
        .collect();
    let read = wb.read_slicers.iter();
    read.filter(|name| !here.contains(name.as_str())).collect()
}

pub(super) fn are_needed(wb: &Workbook) -> bool {
    let has_any = wb.sheets.iter().any(|sheet| !sheet.slicers.is_empty());
    let is_changed = |pivot: &PivotSummary| {
        let is_dirty = pivot.origin.as_ref().is_none_or(|origin| origin.dirty);
        is_dirty && !pivot.slicers.is_empty()
    };
    !gone(wb).is_empty()
        || (has_any
            && wb.sheets.iter().any(|sheet| {
                sheet.slicers.iter().any(|own| own.changed)
                    || sheet.moved
                    || sheet.summaries.values().any(is_changed)
            }))
        // A deleted sheet takes the parts of all slicers along.
        || (has_any && wb.source.as_ref().is_some_and(|s| s.names.len() > wb.sheets.len()))
}

/// A pivot table as the package has it.
struct Target {
    sheet: String,
    name: String,
    table: String,
}

pub(super) fn write(wb: &Workbook, parts: &mut Parts<'_>) -> Option<()> {
    let sheets = parts.sheets()?;
    for name in gone(wb) {
        remove(parts, &sheets, name)?;
    }
    let mut count = 0_usize;
    for (index, own) in wb.sheets.iter().enumerate() {
        for slicer in &own.slicers {
            let mut targets = Vec::new();
            let mut first = None;
            for (at, cell) in wb.sliced_by(slicer.id) {
                let pivot = wb.sheets[at].summaries.get(&cell)?;
                first = first.or(Some(pivot));
                if let Some(own) = target(parts, sheets.get(at)?, pivot) {
                    targets.push(own);
                }
            }
            let Some(first) = first.filter(|_| !targets.is_empty()) else {
                continue;
            };
            let is_changed = slicer.changed
                || wb.sliced_by(slicer.id).iter().any(|(at, cell)| {
                    let pivot = wb.sheets[*at].summaries.get(cell);
                    let origin = pivot.and_then(|pivot| pivot.origin.as_ref());
                    origin.is_none_or(|origin| origin.dirty)
                });
            let (_, path) = sheets.get(index)?;
            let known = card(parts, path, &slicer.name);
            if known.is_some() && !is_changed {
                continue;
            }
            count += targets.len();
            let body = choice(wb, parts, slicer, first, &targets)?;
            match known {
                Some((list, cache)) => update(parts, slicer, (&list, &cache), &body)?,
                None => add(parts, path, slicer, &body)?,
            }
        }
    }
    tracing::debug!(slicer_targets = count, "wrote slicers");
    Some(())
}

/// The pivot table of the model in the finished package, known by its place.
fn target(
    parts: &mut Parts<'_>,
    (number, path): &(String, String),
    pivot: &PivotSummary,
) -> Option<Target> {
    let a = pivot.output;
    let area = format!(
        "{}:{}",
        format_cell_ref(a.start_row, a.start_col),
        format_cell_ref(a.end_row, a.end_col)
    );
    let one = format_cell_ref(a.start_row, a.start_col);
    for link in parts.links(path) {
        let Some(table) = link.part.clone().filter(|_| link.is("pivotTable")) else {
            continue;
        };
        let xml = parts.text(&table)?;
        let doc = Document::parse(&xml).ok()?;
        let root = doc.root_element();
        let place = child(root, "location").and_then(|node| node.attribute("ref"));
        let is_own = match &pivot.origin {
            Some(origin) => origin.table.eq_ignore_ascii_case(&table),
            None => place.is_some_and(|place| place == area || place == one),
        };
        if is_own {
            return Some(Target {
                sheet: number.clone(),
                name: root.attribute("name")?.to_owned(),
                table,
            });
        }
    }
    None
}

/// What a slicer filters and which items are chosen, as the part with its choice has it.
struct Choice {
    /// The name of the field in the cache.
    field: String,
    tables: String,
    data: String,
}

fn choice(
    wb: &Workbook,
    parts: &mut Parts<'_>,
    slicer: &Slicer,
    pivot: &PivotSummary,
    targets: &[Target],
) -> Option<Choice> {
    let table = &targets.first()?.table;
    let links = parts.links(table);
    let cache = links.iter().find(|link| link.is("pivotCacheDefinition"))?;
    let cache = cache.part.clone()?;
    let xml = parts.text(&cache)?;
    let doc = Document::parse(&xml).ok()?;
    let fields = child(doc.root_element(), "cacheFields")?;
    let at = (slicer.field - pivot.range.start_col) as usize;
    let field = elements(fields).nth(at)?;
    let shared = child(field, "sharedItems").into_iter().flat_map(elements);
    let values: Vec<_> = shared.map(|item| item_value(item, wb.date_1904)).collect();
    let chosen = pivot.filters.get(&slicer.field);
    let chosen: HashSet<&str> = chosen.into_iter().flatten().map(String::as_str).collect();
    let mut items = format!(r#"<items count="{}">"#, values.len());
    for index in arranged(&values, pivot.order_of(slicer.field)) {
        let is_chosen = chosen.is_empty() || chosen.contains(key(&values[index]).2.as_str());
        let sign = if is_chosen { r#" s="1""# } else { "" };
        items.push_str(&format!(r#"<i x="{index}"{sign}/>"#));
    }
    items.push_str("</items>");
    let number = cache_number(parts, &cache, &xml)?;
    let tables: String = targets
        .iter()
        .map(|own| {
            let name = escape(&own.name);
            format!(r#"<pivotTable tabId="{}" name="{name}"/>"#, own.sheet)
        })
        .collect();
    Some(Choice {
        field: field.attribute("name")?.to_owned(),
        tables: format!(r#"<pivotTables xmlns="{X14}">{tables}</pivotTables>"#),
        data: format!(
            r#"<data xmlns="{X14}"><tabular pivotCacheId="{number}">{items}</tabular></data>"#
        ),
    })
}

/// The number that slicers know the cache by. A new one gets that of the workbook.
fn cache_number(parts: &mut Parts<'_>, cache: &str, xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let mut inner = doc.root_element().descendants();
    let own = inner.find(|node| node.has_tag_name((X14, "pivotCacheDefinition")));
    if let Some(number) = own.and_then(|node| node.attribute("pivotCacheId")) {
        return Some(number.to_owned());
    }
    let links = parts.links(BOOK);
    let link = links.iter().find(|link| {
        let part = link.part.as_deref();
        part.is_some_and(|part| part.eq_ignore_ascii_case(cache))
    })?;
    let book = parts.text(BOOK)?;
    let book = Document::parse(&book).ok()?;
    let list = child(book.root_element(), "pivotCaches")?;
    let node = elements(list).find(|node| node.attribute((R, "id")) == Some(&*link.id))?;
    let number = node.attribute("cacheId")?.to_owned();
    let order = [
        "cacheSource",
        "cacheFields",
        "cacheHierarchies",
        "kpis",
        "tupleCache",
        "calculatedItems",
        "calculatedMembers",
        "dimensions",
        "measureGroups",
        "maps",
        "extLst",
    ];
    let own = format!(r#"<x14:pivotCacheDefinition pivotCacheId="{number}"/>"#);
    let new = in_extension(xml, &order, IN_CACHE, None, &own)?;
    parts.put(cache, new);
    Some(number)
}

/// The list with a card and the part with its choice, if the package has them.
fn card(parts: &mut Parts<'_>, sheet: &str, name: &str) -> Option<(String, String)> {
    for link in parts.links(sheet) {
        let Some(list) = link.part.clone().filter(|_| link.is("slicer")) else {
            continue;
        };
        let Some(xml) = parts.text(&list) else {
            continue;
        };
        let doc = Document::parse(&xml).ok()?;
        let mut all = elements(doc.root_element());
        if let Some(node) = all.find(|node| node.attribute("name") == Some(name)) {
            let cache = node.attribute("cache")?.to_owned();
            return Some((list, cache_part(parts, &cache)?));
        }
    }
    None
}

/// The part with the choice that has this name.
fn cache_part(parts: &mut Parts<'_>, name: &str) -> Option<String> {
    for link in parts.links(BOOK) {
        let Some(path) = link.part.clone().filter(|_| link.is("slicerCache")) else {
            continue;
        };
        let Some(xml) = parts.text(&path) else {
            continue;
        };
        let doc = Document::parse(&xml).ok()?;
        if doc.root_element().attribute("name") == Some(name) {
            return Some(path);
        }
    }
    None
}

const CACHE_ORDER: [&str; 3] = ["pivotTables", "data", "extLst"];

fn update(
    parts: &mut Parts<'_>,
    slicer: &Slicer,
    (list, cache): (&str, &str),
    Choice { tables, data, .. }: &Choice,
) -> Option<()> {
    let xml = parts.text(cache)?;
    let connected = with_child(&xml, &CACHE_ORDER, "pivotTables", tables)?;
    let doc = Document::parse(&connected).ok()?;
    let old = child(doc.root_element(), "data").and_then(|data| child(data, "tabular"));
    let fresh = Document::parse(data).ok()?;
    let fresh = child(fresh.root_element(), "tabular")?;
    let new = match old {
        // How it is sorted and what it shows stays.
        Some(old) => {
            let mut edits = Edits::new(&connected);
            edits.attribute(old, "pivotCacheId", fresh.attribute("pivotCacheId"));
            let items = &data[child(fresh, "items")?.range()];
            let items = items.replacen("<items", &format!(r#"<items xmlns="{X14}""#), 1);
            match child(old, "items") {
                Some(own) => edits.replace(own.range(), items),
                None => edits.append(old, &items),
            }
            edits.finish()
        }
        None => with_child(&connected, &CACHE_ORDER, "data", data)?,
    };
    parts.put(cache, new);
    let xml = parts.text(list)?;
    let doc = Document::parse(&xml).ok()?;
    let mut all = elements(doc.root_element());
    let node = all.find(|node| node.attribute("name") == Some(&*slicer.name))?;
    let mut edits = Edits::new(&xml);
    edits.attribute(node, "caption", Some(&slicer.caption));
    let new = edits.finish();
    parts.put(list, new);
    Some(())
}

fn add(
    parts: &mut Parts<'_>,
    sheet: &str,
    slicer: &Slicer,
    Choice {
        field,
        tables,
        data,
    }: &Choice,
) -> Option<()> {
    let name = cache_name(parts, &slicer.name)?;
    let path = parts.free("xl/slicerCaches/slicerCache", "xml")?;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<slicerCacheDefinition xmlns="{X14}" name="{}" sourceName="{}">{tables}{data}</slicerCacheDefinition>"#,
        escape(&name),
        escape(field)
    );
    parts.add(&path, CACHE_TYPE, xml)?;
    let id = parts.link(BOOK, CACHE, &path)?;
    let book = parts.text(BOOK)?;
    let own = format!(r#"<x14:slicerCache xmlns:r="{R}" r:id="{id}"/>"#);
    let book = in_extension(&book, &workbook::ORDER, IN_BOOK, Some("slicerCaches"), &own)?;
    let book = with_name(&book, &name)?;
    parts.put(BOOK, book);

    let node = format!(
        r#"<slicer xmlns="{X14}" name="{}" cache="{}" caption="{}" rowHeight="241300"/>"#,
        escape(&slicer.name),
        escape(&name),
        escape(&slicer.caption)
    );
    let links = parts.links(sheet);
    let list = links.iter().find(|link| link.is("slicer"));
    match list.and_then(|link| link.part.clone()) {
        Some(list) => {
            let xml = appended(&parts.text(&list)?, &node)?;
            parts.put(&list, xml);
        }
        None => {
            let list = parts.free("xl/slicers/slicer", "xml")?;
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<slicers xmlns="{X14}">{node}</slicers>"#
            );
            parts.add(&list, CARD_TYPE, xml)?;
            let id = parts.link(sheet, CARD, &list)?;
            let xml = parts.text(sheet)?;
            let own = format!(r#"<x14:slicer xmlns:r="{R}" r:id="{id}"/>"#);
            let new = in_extension(&xml, &sheet::ORDER, IN_SHEET, Some("slicerList"), &own)?;
            parts.put(sheet, new);
        }
    }
    frame(parts, sheet, slicer)
}

/// Excel wants a name in the workbook for each choice.
fn with_name(book: &str, name: &str) -> Option<String> {
    let defined = format!(r#"<definedName name="{}">#N/A</definedName>"#, escape(name));
    let doc = Document::parse(book).ok()?;
    let Some(list) = child(doc.root_element(), "definedNames") else {
        let list = format!("<definedNames>{defined}</definedNames>");
        return with_child(book, &workbook::ORDER, "definedNames", &list);
    };
    if elements(list).any(|node| node.attribute("name") == Some(name)) {
        return Some(book.to_owned());
    }
    let mut edits = Edits::new(book);
    edits.append(list, &super::super::super::xml::adopt(&defined, list));
    Some(edits.finish())
}

/// A name for the part with the choice. Formulas can have it, so it has no spaces.
fn cache_name(parts: &mut Parts<'_>, name: &str) -> Option<String> {
    let is_plain = |c: char| c.is_alphanumeric() || c == '_';
    let plain: String = name
        .chars()
        .map(|c| if is_plain(c) { c } else { '_' })
        .take(200)
        .collect();
    let stem = format!("Slicer_{plain}");
    let mut new = stem.clone();
    for next in 1..=crate::MAX_SLICERS {
        if cache_part(parts, &new).is_none() {
            return Some(new);
        }
        new = format!("{stem}{next}");
    }
    None
}

/// The place of the card in the drawing of its sheet.
fn frame(parts: &mut Parts<'_>, sheet: &str, slicer: &Slicer) -> Option<()> {
    let links = parts.links(sheet);
    let known = links.iter().find(|link| link.is("drawing"));
    let path = match known.and_then(|link| link.part.clone()) {
        Some(path) => path,
        None => {
            let path = parts.free("xl/drawings/drawing", "xml")?;
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<xdr:wsDr xmlns:xdr="{DRAWING}" xmlns:a="{ART}"></xdr:wsDr>"#
            );
            parts.add(&path, DRAWING_TYPE, xml)?;
            let id = parts.link(sheet, &format!("{R}/drawing"), &path)?;
            let xml = parts.text(sheet)?;
            let node = format!(r#"<drawing xmlns:r="{R}" r:id="{id}"/>"#);
            let new = with_child(&xml, &sheet::ORDER, "drawing", &node)?;
            parts.put(sheet, new);
            path
        }
    };
    let xml = parts.text(&path)?;
    let doc = Document::parse(&xml).ok()?;
    let numbers = doc.descendants().filter(|n| n.tag_name().name() == "cNvPr");
    let numbers = numbers.filter_map(|n| n.attribute("id")?.parse::<u32>().ok());
    let id = numbers.max().unwrap_or(1).saturating_add(1);
    let (row, col) = slicer.anchor;
    let name = escape(&slicer.name);
    let corner = |tag: &str, row: u32, col: u32| {
        format!(
            "<xdr:{tag}><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:{tag}>"
        )
    };
    let body = format!(
        r#"<xdr:twoCellAnchor xmlns:xdr="{DRAWING}" xmlns:a="{ART}" editAs="absolute">{}{}<mc:AlternateContent xmlns:mc="{CHOICE}" xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"><mc:Choice Requires="a14"><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="{name}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{FRAME}"><sle:slicer xmlns:sle="{FRAME}" name="{name}"/></a:graphicData></a:graphic></xdr:graphicFrame></mc:Choice><mc:Fallback/></mc:AlternateContent><xdr:clientData/></xdr:twoCellAnchor>"#,
        corner("from", row, col),
        corner("to", row + 13, col + 2)
    );
    let new = appended(&xml, &body)?;
    parts.put(&path, new);
    Some(())
}

fn remove(parts: &mut Parts<'_>, sheets: &[(String, String)], name: &str) -> Option<()> {
    for (_, sheet) in sheets {
        let Some((list, cache)) = card(parts, sheet, name) else {
            continue;
        };
        let xml = parts.text(&list)?;
        let doc = Document::parse(&xml).ok()?;
        let all: Vec<_> = elements(doc.root_element()).collect();
        let node = all.iter().find(|n| n.attribute("name") == Some(name))?;
        let title = node.attribute("cache").unwrap_or_default().to_owned();
        if all.len() == 1 {
            drop_part(parts, sheet, &list, (&sheet::ORDER, "slicerList"))?;
        } else {
            let mut edits = Edits::new(&xml);
            edits.remove(*node);
            let new = edits.finish();
            parts.put(&list, new);
        }
        // Two cards can have one choice.
        let mut is_used = false;
        for (_, sheet) in sheets {
            for link in parts.links(sheet) {
                let part = link.part.clone().filter(|_| link.is("slicer"));
                if let Some(xml) = part.and_then(|part| parts.text(&part)) {
                    let doc = Document::parse(&xml).ok()?;
                    let mut all = elements(doc.root_element());
                    is_used |= all.any(|n| n.attribute("cache") == Some(&*title));
                }
            }
        }
        if !is_used {
            drop_part(parts, BOOK, &cache, (&workbook::ORDER, "slicerCaches"))?;
        }
        let links = parts.links(sheet);
        let drawing = links.iter().find(|link| link.is("drawing"));
        if let Some(path) = drawing.and_then(|link| link.part.clone()) {
            let xml = parts.text(&path)?;
            let doc = Document::parse(&xml).ok()?;
            let mut edits = Edits::new(&xml);
            let is_frame = |n: roxmltree::Node<'_, '_>| {
                n.has_tag_name((FRAME, "slicer")) && n.attribute("name") == Some(name)
            };
            for anchor in elements(doc.root_element()) {
                if anchor.descendants().any(is_frame) {
                    edits.remove(anchor);
                }
            }
            let new = edits.finish();
            parts.put(&path, new);
        }
        return Some(());
    }
    Some(())
}

/// Take a part away with its link and its entry in a list of the extensions of its owner.
fn drop_part(
    parts: &mut Parts<'_>,
    owner: &str,
    path: &str,
    (order, list): (&[&str], &str),
) -> Option<()> {
    let links = parts.links(owner);
    let link = links.iter().find(|link| {
        let part = link.part.as_deref();
        part.is_some_and(|part| part.eq_ignore_ascii_case(path))
    })?;
    let id = link.id.clone();
    let xml = parts.text(owner)?;
    let doc = Document::parse(&xml).ok()?;
    let mut edits = Edits::new(&xml);
    let mut inner = doc.root_element().descendants();
    let list = inner.find(|n| n.has_tag_name((X14, list)));
    if let Some(list) = list {
        if elements(list).count() > 1 {
            let mut own = elements(list);
            if let Some(node) = own.find(|n| n.attribute((R, "id")) == Some(&*id)) {
                edits.remove(node);
            }
            let new = edits.finish();
            parts.put(owner, new);
        } else if let Some(extension) = list.parent_element() {
            let all = extension.parent_element();
            match all.filter(|all| elements(*all).count() == 1) {
                Some(_) => {
                    let new = with_child(&xml, order, "extLst", "")?;
                    parts.put(owner, new);
                }
                None => {
                    edits.remove(extension);
                    let new = edits.finish();
                    parts.put(owner, new);
                }
            }
        }
    }
    parts.unlink(owner, &id)?;
    parts.remove(path)
}

/// Put an element in the extension of the first element with this address. `list` is the
/// element around it there.
fn in_extension(
    xml: &str,
    order: &[&str],
    address: &str,
    list: Option<&str>,
    body: &str,
) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let extensions = child(root, "extLst");
    let mut all = extensions.into_iter().flat_map(elements);
    let own = all.find(|ext| {
        let uri = ext.attribute("uri").unwrap_or_default();
        uri.eq_ignore_ascii_case(address)
    });
    let known = match (own, list) {
        (Some(own), Some(list)) => elements(own).find(|n| n.has_tag_name((X14, list))),
        (own, _) => own,
    };
    let prefixed = body.replacen(' ', &format!(r#" xmlns:x14="{X14}" "#), 1);
    let mut edits = Edits::new(xml);
    if let Some(known) = known {
        edits.append(known, &prefixed);
        return Some(edits.finish());
    }
    let whole = match list {
        Some(list) => format!("<x14:{list}>{body}</x14:{list}>"),
        None => body.to_owned(),
    };
    if let Some(own) = own {
        edits.append(
            own,
            &whole.replacen('>', &format!(r#" xmlns:x14="{X14}">"#), 1),
        );
        return Some(edits.finish());
    }
    let space = root.tag_name().namespace().unwrap_or_default();
    let new = format!(r#"<ext xmlns="{space}" uri="{address}" xmlns:x14="{X14}">{whole}</ext>"#);
    match extensions {
        Some(extensions) => {
            edits.append(extensions, &new);
            Some(edits.finish())
        }
        None => with_child(
            xml,
            order,
            "extLst",
            &format!(r#"<extLst xmlns="{space}">{new}</extLst>"#),
        ),
    }
}
