// SPDX-License-Identifier: MPL-2.0
//! Which results in a saved file Jadawel worked out itself. Nobody else has checked them, so
//! they must not stay in their cells as the ones of Excel do.
//!
//! They are listed in a part of their own, together with a number made of all other parts.
//! Another program that saves the file writes these parts anew. If it takes the list along,
//! the number is wrong and the list does not count.
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek};

use roxmltree::Document;
use zip::{ZipArchive, ZipWriter};

use super::package::TYPES;
use super::xml::{elements, escape, raw, tag_name, Edits};
use crate::model::{CellError, CellValue, Workbook, WorkedOut};
use crate::security::{parse_xml_safe, SafeZip, SecurityLimits};
use crate::write::{cell_ref_a1, write_drawing_part};

pub(crate) const PART: &str = "xl/jadawelResults.xml";
const BOOK_LINKS: &str = "xl/_rels/workbook.xml.rels";
const TYPE: &str = "application/vnd.jadawel.results+xml";
/// The kind of the link from the workbook, and the namespace of the list.
const KIND: &str = "https://github.com/Hamza-Labs-Core/Jadawel/relationships/results";

/// Put the list into a file that was just written.
pub(crate) fn add(wb: &Workbook, saved: Vec<u8>) -> Vec<u8> {
    let sheets = sheets(wb);
    let opens = |new: &Vec<u8>| super::opens_again(new, &SecurityLimits::default());
    with_list(&saved, &sheets).filter(opens).unwrap_or(saved)
}

/// The cells of each sheet, as they are in the list.
fn sheets(wb: &Workbook) -> String {
    let mut out = String::new();
    for sheet in &wb.sheets {
        let mut runs = BTreeMap::<(Option<&str>, u32), Vec<(u32, u32)>>::new();
        for (&(row, col), cell) in sheet.cells.iter().filter(|(_, cell)| cell.worked_out.0) {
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

/// The file with this list instead of the one it may have, or `None` if there is no change.
fn with_list(saved: &[u8], sheets: &str) -> Option<Vec<u8>> {
    let mut old = ZipArchive::new(Cursor::new(saved)).ok()?;
    let names: Vec<String> = (0..old.len())
        .map(|index| Some(old.by_index_raw(index).ok()?.name().ok()?.into_owned()))
        .collect::<Option<_>>()?;
    let is_ours = |name: &str| name.eq_ignore_ascii_case(PART);
    if sheets.is_empty() && !names.iter().any(|name| is_ours(name)) {
        return None;
    }
    let is_new = !sheets.is_empty();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut linked = 0;
    for (index, name) in names.iter().enumerate() {
        if is_ours(name) {
            continue;
        }
        let edit = match name {
            name if name.eq_ignore_ascii_case(TYPES) => types,
            name if name.eq_ignore_ascii_case(BOOK_LINKS) => links,
            _ => {
                zip.raw_copy_file(old.by_index_raw(index).ok()?).ok()?;
                continue;
            }
        };
        let mut xml = String::new();
        old.by_index(index).ok()?.read_to_string(&mut xml).ok()?;
        let start = xml.len() - xml.trim_start_matches('\u{feff}').len();
        let xml = edit(&xml[start..], is_new)?;
        write_drawing_part(&mut zip, name, xml.as_bytes()).ok()?;
        linked += 1;
    }
    if linked != 2 {
        return None;
    }
    let saved = zip.finish().ok()?.into_inner();
    if !is_new {
        return Some(saved);
    }
    let print = print(&mut ZipArchive::new(Cursor::new(&saved[..])).ok()?)?;
    let list = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <results xmlns=\"{KIND}\" print=\"{print}\">{sheets}</results>"
    );
    let mut zip = ZipWriter::new_append(Cursor::new(saved)).ok()?;
    write_drawing_part(&mut zip, PART, list.as_bytes()).ok()?;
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

fn types(xml: &str, is_new: bool) -> Option<String> {
    let name = format!("/{PART}");
    replaced(
        xml,
        |node| {
            let part = node.attribute("PartName");
            part.is_some_and(|part| part.eq_ignore_ascii_case(&name))
        },
        |_, prefix| {
            let new = format!(r#"<{prefix}Override PartName="{name}" ContentType="{TYPE}"/>"#);
            is_new.then_some(new)
        },
    )
}

fn links(xml: &str, is_new: bool) -> Option<String> {
    let is_ours = |node: roxmltree::Node<'_, '_>| node.attribute("Type") == Some(KIND);
    replaced(xml, is_ours, |root, prefix| {
        let used = |id: &String| {
            let mut links = elements(root).filter(|node| !is_ours(*node));
            links.any(|node| {
                node.attribute("Id")
                    .is_some_and(|n| n.eq_ignore_ascii_case(id))
            })
        };
        let id = (1..)
            .map(|n| format!("rIdResults{n}"))
            .find(|id| !used(id))?;
        let target = PART.trim_start_matches("xl/");
        let new = format!(r#"<{prefix}Relationship Id="{id}" Type="{KIND}" Target="{target}"/>"#);
        is_new.then_some(new)
    })
}

/// A number that changes with every part but the list. The file has the sums already.
pub(crate) fn print<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Option<String> {
    let mut parts = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).ok()?;
        let name = entry.name().ok()?.to_ascii_lowercase();
        if !name.eq_ignore_ascii_case(PART) {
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

/// Mark the results in a file that was just read, if the list still counts.
pub(crate) fn read(wb: &mut Workbook, zip: &mut SafeZip, limits: &SecurityLimits) {
    if !zip.has_exactly(PART) {
        return;
    }
    let Ok(Some(xml)) = zip.read_utf8(PART) else {
        return;
    };
    let Ok(doc) = parse_xml_safe(PART, &xml, limits) else {
        return;
    };
    let root = doc.root_element();
    let print = zip.print();
    if root.tag_name().namespace() != Some(KIND)
        || print.is_none()
        || root.attribute("print") != print.as_deref()
    {
        return;
    }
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
                    cell.worked_out = WorkedOut(true);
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
