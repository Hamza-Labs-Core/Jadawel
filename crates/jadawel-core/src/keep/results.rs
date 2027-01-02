// SPDX-License-Identifier: MPL-2.0
//! Which results in a saved file Jadawel worked out itself. Nobody else has checked them, so
//! they must not stay in their cells as the ones of Excel do.
//!
//! They are listed in a custom XML part, which is the place of the format for data of other
//! programs, together with a number made of all other parts. Another program that saves the
//! file writes these parts anew. It takes the list along, but then the number is wrong and
//! the list does not count.
//!
//! The same part has the results that were out of date, see [`super::old_results`], and the cells
//! of data tables without a result, because `#NAME?` in one of them does not say which it is.
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek};

use roxmltree::Document;
use zip::{ZipArchive, ZipWriter};

use super::package::TYPES;
use super::xml::{elements, escape, raw, tag_name, Edits};
use crate::model::{CellError, CellValue, Workbook};
use crate::security::{parse_xml_safe, SafeZip, SecurityLimits};
use crate::what_if::DataTable;
use crate::write::{cell_ref_a1, write_drawing_part};

const BOOK_LINKS: &str = "xl/_rels/workbook.xml.rels";
/// The namespace of the list, by which it is found.
const KIND: &str = "https://github.com/Hamza-Labs-Core/Jadawel/results";
/// The name of the list among the custom XML parts of a file.
const ID: &str = "{6F0C2B7E-5D0B-4B0C-9C43-1E1F6A7D2B84}";
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006";
const PROPERTIES: &str = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";

/// A list in a file, and the lower-case names of its parts.
#[derive(Debug)]
pub(crate) struct List {
    xml: String,
    parts: Vec<String>,
}

/// The names of a custom XML part, of its properties and of the link between them.
fn names_of(number: u32) -> [String; 3] {
    [
        format!("customXml/item{number}.xml"),
        format!("customXml/itemProps{number}.xml"),
        format!("customXml/_rels/item{number}.xml.rels"),
    ]
}

/// The last part of a path, in lower case.
fn file_name(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.to_ascii_lowercase()
}

/// The lists in a file with these parts. There is more than one if another program put
/// files together.
fn lists(names: &[String], mut text: impl FnMut(&str) -> Option<String>) -> Vec<List> {
    let mut found = Vec::new();
    for name in names {
        let lower = name.to_ascii_lowercase();
        let number = lower.strip_prefix("customxml/item");
        let number = number.and_then(|rest| rest.strip_suffix(".xml"));
        let Some(number) = number.and_then(|number| number.parse::<u32>().ok()) else {
            continue;
        };
        let Some(xml) = text(name).filter(|xml| xml.contains(KIND)) else {
            continue;
        };
        let is_list = Document::parse(xml.trim_start_matches('\u{feff}'))
            .is_ok_and(|doc| doc.root_element().tag_name().namespace() == Some(KIND));
        if !is_list {
            continue;
        }
        let links = names_of(number)[2].to_ascii_lowercase();
        let mut parts = vec![lower];
        let written = names.iter().find(|name| name.eq_ignore_ascii_case(&links));
        if let Some(written) = written {
            let xml = text(written).unwrap_or_default();
            if let Ok(doc) = Document::parse(xml.trim_start_matches('\u{feff}')) {
                let targets = elements(doc.root_element()).filter_map(|n| n.attribute("Target"));
                parts.extend(targets.map(|target| format!("customxml/{}", file_name(target))));
            }
            parts.push(links);
        }
        found.push(List { xml, parts });
    }
    found
}

/// Put the list into a file that was just written.
pub(crate) fn add(wb: &Workbook, saved: Vec<u8>) -> Vec<u8> {
    let sheets = sheets(wb) + &unresolved(wb);
    let old = super::old_results::list(wb);
    let opens = |new: &Vec<u8>| super::opens_again(new, &wb.limits);
    let with = |sheets: &str| with_list(&saved, sheets).filter(opens);
    let new = with(&format!("{sheets}{old}"));
    // The first list matters more if both are too much for one part.
    let new = new.or_else(|| with(&sheets).filter(|_| !old.is_empty()));
    new.unwrap_or(saved)
}

/// The cells of each sheet, as they are in the list.
fn sheets(wb: &Workbook) -> String {
    let mut out = String::new();
    for sheet in &wb.sheets {
        let mut runs = BTreeMap::<(Option<&str>, u32), Vec<(u32, u32)>>::new();
        for (&(row, col), cell) in sheet.cells.busy().filter(|(_, cell)| cell.worked_out.0) {
            let error = match cell.value {
                CellValue::Error(error) if error.is_ours() => Some(error.as_str()),
                _ => None,
            };
            let runs = runs.entry((error, col)).or_default();
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == row => *last = row,
                _ => runs.push((row, row)),
            }
        }
        if runs.is_empty() {
            continue;
        }
        out += &format!("<sheet name=\"{}\">", escape(&sheet.name));
        for ((error, col), runs) in runs {
            out += "<cells";
            if let Some(error) = error {
                // The file has `#VALUE!` in the cell.
                out += &format!(" error=\"{}\"", error.trim_matches(['#', '!']));
            }
            out += " ref=\"";
            for (index, (first, last)) in runs.into_iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                out += &cell_ref_a1(first, col);
                if first != last {
                    out.push(':');
                    out += &cell_ref_a1(last, col);
                }
            }
            out += "\"/>";
        }
        out += "</sheet>";
    }
    out
}

/// The cells of data tables without a result. An older version looks for sheets by `name`, and
/// passes over this.
fn unresolved(wb: &Workbook) -> String {
    let mut out = String::new();
    for sheet in &wb.sheets {
        let cells = sheet.cells.busy().filter(|(_, cell)| cell.worked_out.1);
        let cells: Vec<String> = cells.map(|(at, _)| cell_ref_a1(at.0, at.1)).collect();
        if !cells.is_empty() {
            let name = escape(&sheet.name);
            out += &format!("<unresolved sheet=\"{name}\" ref=\"{}\"/>", cells.join(" "));
        }
    }
    out
}

/// Take note of the cells of data tables that had no result when the file was saved.
fn read_unresolved(wb: &mut Workbook, root: roxmltree::Node<'_, '_>) {
    for node in elements(root).filter(|node| node.tag_name().name() == "unresolved") {
        let name = node.attribute("sheet");
        let sheet = wb.sheets.iter_mut().find(|s| Some(&*s.name) == name);
        let Some(sheet) = sheet else {
            continue;
        };
        let tables = sheet.cells.busy().filter_map(|(_, c)| DataTable::of(c));
        let tables: Vec<_> = tables.collect();
        let places = node.attribute("ref").unwrap_or_default();
        // No cell is in the list twice.
        for place in places.split_ascii_whitespace().take(sheet.cells.len()) {
            let Some((row, col)) = crate::model::parse_cell_ref(place) else {
                continue;
            };
            if tables.iter().any(|table| table.body.contains(row, col)) {
                if let Some(cell) = sheet.cells.get_mut(&(row, col)) {
                    cell.worked_out.1 = true;
                }
            }
        }
        // What the table reads now would say that an older result in it belongs to that.
        for table in tables {
            let is_old = table.positions().any(|at| {
                let cell = sheet.cells.get(&at);
                cell.is_some_and(crate::formula::shows_unresolved)
            });
            let first = (table.body.start_row, table.body.start_col);
            if let Some(cell) = sheet.cells.get_mut(&first).filter(|_| is_old) {
                cell.inputs.0 = crate::formula::WAS_OLD;
            }
        }
    }
}

/// The file with this list instead of the one it may have, or `None` if there is no change.
fn with_list(saved: &[u8], sheets: &str) -> Option<Vec<u8>> {
    let mut old = ZipArchive::new(Cursor::new(saved)).ok()?;
    let names: Vec<String> = (0..old.len())
        .map(|index| Some(old.by_index_raw(index).ok()?.name().ok()?.into_owned()))
        .collect::<Option<_>>()?;
    let mut text = |name: &str| {
        let mut text = String::new();
        let index = names.iter().position(|n| n == name)?;
        let mut part = old.by_index(index).ok()?;
        part.read_to_string(&mut text).ok()?;
        Some(text)
    };
    let gone: Vec<String> = lists(&names, &mut text)
        .into_iter()
        .flat_map(|list| list.parts)
        .collect();
    if sheets.is_empty() && gone.is_empty() {
        return None;
    }
    let left: Vec<String> = names
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .filter(|name| !gone.contains(name))
        .collect();
    let is_free = |number: &u32| {
        let new = names_of(*number).map(|name| name.to_ascii_lowercase());
        !new.iter().any(|name| left.contains(name))
    };
    let number = (1..).find(is_free).filter(|_| !sheets.is_empty());
    let edited =
        |name: &String| name.eq_ignore_ascii_case(TYPES) || name.eq_ignore_ascii_case(BOOK_LINKS);
    let mut new = Vec::new();
    for name in names.iter().filter(|name| edited(name)) {
        let xml = text(name)?;
        let xml = xml.trim_start_matches('\u{feff}');
        new.push(if name.eq_ignore_ascii_case(TYPES) {
            types(xml, &gone, number)?
        } else {
            links(xml, &gone, number)?
        });
    }
    if new.len() != 2 {
        return None;
    }
    let mut new = new.into_iter();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (index, name) in names.iter().enumerate() {
        if edited(name) {
            write_drawing_part(&mut zip, name, new.next()?.as_bytes()).ok()?;
        } else if !gone.contains(&name.to_ascii_lowercase()) {
            zip.raw_copy_file(old.by_index_raw(index).ok()?).ok()?;
        }
    }
    let saved = zip.finish().ok()?.into_inner();
    let Some(number) = number else {
        return Some(saved);
    };
    let print = print(&mut ZipArchive::new(Cursor::new(&saved[..])).ok()?, &[])?;
    let start = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
    let [list, properties, link] = names_of(number);
    let parts = [
        (
            list,
            format!(r#"<results xmlns="{KIND}" print="{print}">{sheets}</results>"#),
        ),
        (
            properties,
            format!(
                r#"<ds:datastoreItem ds:itemID="{ID}" xmlns:ds="{OFFICE}/customXml"><ds:schemaRefs><ds:schemaRef ds:uri="{KIND}"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        ),
        (
            link,
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{OFFICE}/relationships/customXmlProps" Target="itemProps{number}.xml"/></Relationships>"#
            ),
        ),
    ];
    let mut zip = ZipWriter::new_append(Cursor::new(saved)).ok()?;
    for (name, xml) in parts {
        write_drawing_part(&mut zip, &name, (start.to_owned() + &xml).as_bytes()).ok()?;
    }
    Some(zip.finish().ok()?.into_inner())
}

/// `new` as the last one in the root, and without the elements that are `old`.
fn replaced(
    xml: &str,
    old: impl Fn(roxmltree::Node<'_, '_>) -> bool,
    new: impl FnOnce(roxmltree::Node<'_, '_>, &str) -> Option<String>,
) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let root = doc.root_element();
    let mut edits = Edits::new(xml);
    for node in elements(root).filter(|node| old(*node)) {
        edits.remove(node);
    }
    let prefix = match tag_name(&raw(root)[1..]).split_once(':') {
        Some((prefix, _)) => format!("{prefix}:"),
        None => String::new(),
    };
    if let Some(new) = new(root, &prefix) {
        edits.append(root, &new);
    }
    Some(edits.finish())
}

/// The types of the parts without the `gone` ones, and with those of a new list.
fn types(xml: &str, gone: &[String], number: Option<u32>) -> Option<String> {
    let is_gone = |node: roxmltree::Node<'_, '_>| {
        let part = node.attribute("PartName").map(str::to_ascii_lowercase);
        part.is_some_and(|part| gone.iter().any(|gone| part.trim_start_matches('/') == gone))
    };
    replaced(xml, is_gone, |root, prefix| {
        let [list, properties, _] = names_of(number?);
        let is_xml = |node: roxmltree::Node<'_, '_>| {
            let extension = node.attribute("Extension");
            extension.is_some_and(|extension| extension.eq_ignore_ascii_case("xml"))
                && node.attribute("ContentType") == Some("application/xml")
        };
        let mut new =
            format!(r#"<{prefix}Override PartName="/{properties}" ContentType="{PROPERTIES}"/>"#);
        if !elements(root).any(is_xml) {
            new +=
                &format!(r#"<{prefix}Override PartName="/{list}" ContentType="application/xml"/>"#);
        }
        Some(new)
    })
}

/// The links of the workbook without those to `gone` parts, and with one to a new list.
fn links(xml: &str, gone: &[String], number: Option<u32>) -> Option<String> {
    let is_gone = |node: roxmltree::Node<'_, '_>| {
        let kind = node.attribute("Type").unwrap_or_default();
        let target = file_name(node.attribute("Target").unwrap_or_default());
        kind.ends_with("/customXml") && gone.contains(&format!("customxml/{target}"))
    };
    replaced(xml, is_gone, |root, prefix| {
        let [list, ..] = names_of(number?);
        let used = |id: &String| {
            let mut links = elements(root);
            links.any(|node| {
                let other = node.attribute("Id");
                other.is_some_and(|other| other.eq_ignore_ascii_case(id))
            })
        };
        let id = (1..).map(|n| format!("rId{n}")).find(|id| !used(id))?;
        Some(format!(
            r#"<{prefix}Relationship Id="{id}" Type="{OFFICE}/relationships/customXml" Target="../{list}"/>"#
        ))
    })
}

/// A number that changes with every part but these. The file has the sums already.
pub(crate) fn print<R: Read + Seek>(zip: &mut ZipArchive<R>, without: &[String]) -> Option<String> {
    let mut parts = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).ok()?;
        let name = entry.name().ok()?.to_ascii_lowercase();
        if !without.contains(&name) {
            parts.push((name, entry.crc32(), entry.size()));
        }
    }
    parts.sort();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for (name, sum, size) in parts {
        let bytes = name.bytes().chain([0]);
        for byte in bytes.chain(sum.to_le_bytes()).chain(size.to_le_bytes()) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    Some(format!("{hash:016x}"))
}

/// The lists of a file. They are read once.
fn lists_in(zip: &mut SafeZip) -> &[List] {
    if zip.lists.is_none() {
        let names = zip.entry_names();
        let found = lists(&names, |name| zip.read_utf8(name).ok().flatten());
        zip.lists = Some(found);
    }
    zip.lists.as_deref().unwrap_or_default()
}

/// The lower-case names of the parts that belong to a list. A save writes a new one, so
/// nothing is lost with them.
pub(crate) fn own_parts(zip: &mut SafeZip) -> Vec<String> {
    let lists = lists_in(zip).iter();
    lists.flat_map(|list| list.parts.iter().cloned()).collect()
}

/// Mark the results in a file that was just read, if the list still counts.
pub(crate) fn read(wb: &mut Workbook, zip: &mut SafeZip, limits: &SecurityLimits) {
    lists_in(zip);
    let lists = zip.lists.take().unwrap_or_default();
    let [list] = &lists[..] else {
        return;
    };
    let Ok(doc) = parse_xml_safe(&list.parts[0], &list.xml, limits) else {
        return;
    };
    let root = doc.root_element();
    super::old_results::read(wb, zip, root, limits);
    let print = zip.print(&list.parts);
    if print.is_none() || root.attribute("print") != print.as_deref() {
        return;
    }
    read_worked_out(wb, root);
    read_unresolved(wb, root);
}

/// Mark the results that were worked out here.
fn read_worked_out(wb: &mut Workbook, root: roxmltree::Node<'_, '_>) {
    for node in elements(root) {
        let name = node.attribute("name");
        let sheet = wb
            .sheets
            .iter_mut()
            .find(|sheet| Some(&*sheet.name) == name);
        let Some(sheet) = sheet else {
            continue;
        };
        // No cell is in the list twice.
        let mut left = sheet.cells.len();
        for cells in elements(node) {
            let error = cells.attribute("error").map(|name| format!("#{name}!"));
            let error = error.and_then(|code| CellError::from_code(&code));
            let error = error.filter(|error| error.is_ours());
            let places = cells.attribute("ref").unwrap_or_default();
            for run in places.split_ascii_whitespace() {
                let Some(run) = crate::model::parse_range_ref(run) else {
                    continue;
                };
                for row in run.start_row..=run.end_row {
                    if left == 0 {
                        return;
                    }
                    left -= 1;
                    let Some(cell) = sheet.cells.get_mut(&(row, run.start_col)) else {
                        continue;
                    };
                    cell.worked_out.0 = true;
                    if let Some(error) = error {
                        if cell.value == CellValue::Error(CellError::Value) {
                            cell.value = CellValue::Error(error);
                        }
                    }
                }
            }
        }
    }
}
