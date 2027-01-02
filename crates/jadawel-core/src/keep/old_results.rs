// SPDX-License-Identifier: MPL-2.0
//! Which results in a saved file were out of date. Their numbers look like any others, so
//! the file has to say it, or the marks would be gone when it is opened again.
//!
//! The list counts while the file still asks for a complete calculation, which every save
//! of Jadawel writes. Excel takes that out once it has worked out the file and saved it.
//! And a cell counts only if its formula and its value are the ones that were saved.
use std::collections::BTreeMap;
use std::sync::Arc;

use roxmltree::Node;

use super::xml::{child, elements, escape, is_on};
use crate::formula::{text_number, OldResult, WAS_OLD};
use crate::model::{Cell, CellValue, Workbook};
use crate::security::{parse_xml_safe, SafeZip, SecurityLimits};
use crate::what_if::DataTable;
use crate::write::cell_ref_a1;

const BOOK: &str = "xl/workbook.xml";

/// A number for the formula and the value of a cell.
fn sum(wb: &Workbook, cell: &Cell) -> u32 {
    // The file has other names for some functions than somebody types.
    let formula = wb.shown_formula(cell.formula.as_deref().unwrap_or_default());
    let kind = match &cell.value {
        CellValue::Empty => 'e',
        CellValue::Number(_) => 'n',
        CellValue::Bool(_) => 'b',
        CellValue::Error(_) => 'x',
        CellValue::Text(_) | CellValue::RichText(_) => 't',
    };
    let value = cell.value.to_plain_string();
    text_number(&format!("{formula}\n{kind}{value}")) as u32
}

/// The reason, as attributes.
fn reason(wb: &Workbook, why: &OldResult) -> String {
    match why {
        OldResult::Function(name) => format!(" function=\"{}\"", escape(name)),
        OldResult::Name(name) => format!(" name=\"{}\"", escape(name)),
        OldResult::OtherFile => " file=\"1\"".into(),
        OldResult::TooLarge => " large=\"1\"".into(),
        OldResult::Formula => String::new(),
        OldResult::Reads((sheet, row, col)) => match wb.sheets.get(*sheet) {
            Some(sheet) => {
                let cell = cell_ref_a1(*row, *col);
                format!(" reads=\"{cell}\" in=\"{}\"", escape(&sheet.name))
            }
            None => String::new(),
        },
    }
}

fn reason_of(wb: &Workbook, node: Node<'_, '_>) -> OldResult {
    let text = |name| node.attribute(name);
    if let Some(name) = text("function") {
        return OldResult::Function(name.into());
    }
    if let Some(name) = text("name") {
        return OldResult::Name(name.into());
    }
    if text("file").is_some() {
        return OldResult::OtherFile;
    }
    if text("large").is_some() {
        return OldResult::TooLarge;
    }
    let read = text("reads").and_then(crate::model::parse_range_ref);
    let sheet = text("in").and_then(|name| wb.sheets.iter().position(|s| &*s.name == name));
    match read.zip(sheet) {
        Some((cell, sheet)) => OldResult::Reads((sheet, cell.start_row, cell.start_col)),
        None => OldResult::Formula,
    }
}

/// The cells of each sheet, as they are in the list: one run for those of a column that
/// have the same reason, with a number for each of them.
pub(super) fn list(wb: &Workbook) -> String {
    let mut out = String::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        let mut runs = BTreeMap::<(String, u32), Vec<(u32, u32, String)>>::new();
        let cells = wb.old_results.range((index, 0, 0)..(index + 1, 0, 0));
        for (&(_, row, col), why) in cells {
            let Some(cell) = sheet.get_cell(row, col) else {
                continue;
            };
            let sum = format!("{:08x}", sum(wb, cell));
            let runs = runs.entry((reason(wb, why), col)).or_default();
            match runs.last_mut() {
                Some((_, last, sums)) if *last + 1 == row => {
                    *last = row;
                    *sums += &sum;
                }
                _ => runs.push((row, row, sum)),
            }
        }
        if runs.is_empty() {
            continue;
        }
        // An older version looks for sheets by `name`, and passes over this.
        out += &format!("<old sheet=\"{}\">", escape(&sheet.name));
        for ((reason, col), runs) in runs {
            for (first, last, sums) in runs {
                let (first, last) = (cell_ref_a1(first, col), cell_ref_a1(last, col));
                out += &format!("<cells ref=\"{first}:{last}\"{reason} sums=\"{sums}\"/>");
            }
        }
        out += "</old>";
    }
    out
}

/// Whether the file still asks for a complete calculation.
fn asks_for_calculation(zip: &mut SafeZip, limits: &SecurityLimits) -> bool {
    let Ok(Some(xml)) = zip.read_utf8(BOOK) else {
        return false;
    };
    parse_xml_safe(BOOK, &xml, limits).is_ok_and(|doc| {
        let settings = child(doc.root_element(), "calcPr");
        settings.is_some_and(|settings| is_on(settings.attribute("fullCalcOnLoad")))
    })
}

/// Mark the results that were out of date when the file was saved, if they still are.
pub(super) fn read(
    wb: &mut Workbook,
    zip: &mut SafeZip,
    root: Node<'_, '_>,
    limits: &SecurityLimits,
) {
    let lists: Vec<Node<'_, '_>> = elements(root)
        .filter(|node| node.tag_name().name() == "old")
        .collect();
    if lists.is_empty() || !asks_for_calculation(zip, limits) {
        return;
    }
    let mut old = BTreeMap::new();
    for list in lists {
        let name = list.attribute("sheet");
        let Some(index) = wb.sheets.iter().position(|s| Some(&*s.name) == name) else {
            continue;
        };
        for run in elements(list) {
            let sums = run.attribute("sums").unwrap_or_default().as_bytes();
            let place = run.attribute("ref").and_then(crate::model::parse_range_ref);
            let Some(place) = place else {
                continue;
            };
            let why = reason_of(wb, run);
            let rows = place.start_row..=place.end_row;
            for (row, number) in rows.zip(sums.as_chunks::<8>().0) {
                let cell = wb.sheets[index].get_cell(row, place.start_col);
                let number = std::str::from_utf8(number).ok();
                let number = number.and_then(|number| u32::from_str_radix(number, 16).ok());
                if cell.is_some_and(|cell| Some(sum(wb, cell)) == number) {
                    old.insert((index, row, place.start_col), why.clone());
                }
            }
        }
    }
    for (index, sheet) in wb.sheets.iter_mut().enumerate() {
        for (&(row, col), cell) in sheet.cells.busy_mut() {
            if cell.formula.is_none() {
                continue;
            }
            // The cells of an older array formula are old together.
            let is_old = old.contains_key(&(index, row, col))
                || cell.fixed_array().is_some_and(|area| {
                    let rows = (index, area.start_row, 0)..=(index, area.end_row, u32::MAX);
                    let mut others = old.range(rows);
                    others.any(|(&(_, row, col), _)| area.contains(row, col))
                });
            if is_old {
                cell.inputs.0 = WAS_OLD;
            }
        }
    }
    // An older result in a data table is there because it has no new one.
    for (index, sheet) in wb.sheets.iter_mut().enumerate() {
        let tables = sheet.cells.busy().filter_map(|(_, c)| DataTable::of(c));
        let cells: Vec<_> = tables
            .flat_map(DataTable::positions)
            .filter(|at| old.contains_key(&(index, at.0, at.1)))
            .collect();
        for at in cells {
            if let Some(cell) = sheet.cells.get_mut(&at) {
                cell.worked_out.1 = true;
            }
        }
    }
    wb.old_results = Arc::new(old);
}
