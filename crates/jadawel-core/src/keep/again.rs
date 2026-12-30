// SPDX-License-Identifier: MPL-2.0
//! Whether a large workbook that was just saved opens again. Reading it to find out would make
//! a second workbook with millions of cells while the first one is there. So each cell goes
//! through the code that reads it, and is only counted, a few rows at a time.
use std::collections::{HashMap, HashSet};

use roxmltree::Node;

use super::{child, elements, Readings};
use crate::error::{JadawelError, Result};
use crate::filter::AutoFilter;
use crate::losses::{CellContent, Unkept};
use crate::model::{parse_cell_ref, Sheet, SourceFormat, Workbook};
use crate::parser::pieces::{self, Pieces};
use crate::parser::xlsx::{
    account_bytes, list_tables, load_part_rels, parse_cell_node, parse_si_or_is, parse_styles,
    read_book, read_link, read_tables, read_theme, too_many_cells, too_many_strings, RelEntry,
    SharedFormulaDef, MAX_HYPERLINK_CELL_VISITS, MAX_HYPERLINK_RANGE_CELLS,
};
use crate::security::{SafeZip, SecurityLimits};

/// What a workbook takes when it is opened.
#[derive(Default)]
struct Load {
    cells: usize,
    /// Bytes of text.
    text: usize,
    strings: usize,
    /// How often a link was put on a cell.
    link_visits: usize,
    /// Bytes of the sheets without their rows.
    around: usize,
    /// The parts of the sheets, in lower case.
    sheets: HashSet<String>,
}

/// Columns next to each other that give their format to cells without one.
struct Column {
    first: u32,
    last: u32,
    style: usize,
}

/// Check that a workbook which was just saved has no more cells, strings, tables and text than
/// may be opened. The look, the links and the tables go through the code that reads them.
pub(crate) fn check(zip: &mut SafeZip, limits: &SecurityLimits) -> Result<()> {
    Load::of(zip, limits).map(drop)
}

/// Whether the workbook fits into the limits for sure. If not, only reading it tells.
pub(super) fn fits(bytes: &[u8], limits: &SecurityLimits) -> Result<bool> {
    let mut zip = SafeZip::open(bytes, limits.clone())?;
    let load = Load::of(&mut zip, limits)?;
    let mut unpacked = 0u64;
    // The look, the links and the tables are in the text already. Counting them here too can
    // only mean that a workbook is read which would fit.
    let mut others = load.around.saturating_mul(2);
    // Something is there whose size only the reader knows.
    let mut is_unclear = false;
    let most = limits.max_entry_uncompressed_bytes / 2;
    // A part has more bytes than nodes, by far.
    let most = most.min(limits.max_xml_nodes as u64 * 4);
    for name in zip.entry_names() {
        let lower = name.to_ascii_lowercase();
        let is_text = [".xml", ".rels", ".vml"].iter().any(|e| lower.ends_with(e));
        let Some(part) = zip.part(&name)?.filter(|_| is_text) else {
            // Pictures have limits of their own, and a workbook opens without them.
            continue;
        };
        unpacked = unpacked.saturating_add(part.size);
        if lower == "xl/sharedstrings.xml" || load.sheets.contains(&lower) {
            continue;
        }
        if part.size <= most {
            // The cells of a linked workbook take more than their text.
            let size = usize::try_from(part.size).unwrap_or(usize::MAX);
            others = others.saturating_add(size.saturating_mul(4));
        } else {
            is_unclear = true;
        }
    }
    let fits = !is_unclear
        && unpacked <= limits.max_total_uncompressed_bytes
        && load.text.saturating_add(others) <= limits.max_materialized_bytes;
    tracing::debug!(
        bytes = bytes.len(),
        unpacked,
        others,
        fits,
        "looked at a large workbook that was saved"
    );
    Ok(fits)
}

impl Load {
    /// Count what the reader finds in a package. It is an error if that is too much.
    fn of(zip: &mut SafeZip, limits: &SecurityLimits) -> Result<Self> {
        let mut load = Self::default();
        // It never gets any cells.
        let mut look = Workbook::new("", SourceFormat::Xlsx);
        read_theme(zip, &mut look, &mut load.text, limits)?;
        if let Some(xml) = zip.read_utf8("xl/styles.xml")? {
            parse_styles(
                &xml,
                &HashSet::new(),
                &mut look,
                &mut CellContent::default(),
                &mut load.text,
                limits,
            )?;
        }
        drop(look);
        let strings = "xl/sharedStrings.xml";
        if let Some(strings) = Pieces::from_zip(zip, strings, pieces::is_shared_string, limits)? {
            load.strings(&strings, limits)?;
        }
        let book = read_book(zip, &mut load.text, limits)?;
        for path in book.sheets {
            let sheet = Pieces::from_zip(zip, &path, pieces::is_sheet_row, limits)?;
            if let Some(sheet) = sheet {
                let rels = load_part_rels(zip, &path, limits)?;
                let tables = load.sheet(&sheet, &rels, book.date_1904, limits)?;
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                let sheet = &mut Sheet::new("");
                read_tables(zip, folder, tables, &rels, sheet, &mut load.text, limits)?;
            }
            load.sheets.insert(path.to_ascii_lowercase());
        }
        tracing::debug!(
            sheets = load.sheets.len(),
            cells = load.cells,
            strings = load.strings,
            text = load.text,
            "counted the cells of a saved workbook"
        );
        Ok(load)
    }

    fn strings(&mut self, strings: &Pieces<'_>, limits: &SecurityLimits) -> Result<()> {
        let doc = strings.document()?;
        strings.each(doc.root_element(), &mut |item| {
            if item.tag_name().name() != "si" {
                return Ok(());
            }
            if self.strings >= limits.max_shared_strings {
                return Err(too_many_strings(limits));
            }
            self.strings += 1;
            let readings = &mut Readings::default();
            parse_si_or_is(item, readings, &[], &[], &mut self.text, limits).map(drop)
        })
    }

    /// Count a sheet. This gives the relationships of its tables.
    fn sheet(
        &mut self,
        sheet: &Pieces<'_>,
        rels: &HashMap<String, RelEntry>,
        date_1904: bool,
        limits: &SecurityLimits,
    ) -> Result<Vec<String>> {
        let doc = sheet.document()?;
        let root = doc.root_element();
        self.around = self.around.saturating_add(doc.input_text().len());
        let mut tables = Vec::new();
        let mut has_filter = false;
        for section in root.children().filter(|n| n.is_element()) {
            let is_kept = match section.tag_name().name() {
                "scenarios" | "protectedRanges" | "sortState" => true,
                "autoFilter" => {
                    has_filter = AutoFilter::read(section).is_some();
                    true
                }
                // Those after a filter belong to it.
                "extLst" => has_filter && Unkept::can_copy_extensions(section),
                "tableParts" => {
                    list_tables(section, &mut tables, limits)?;
                    false
                }
                _ => false,
            };
            if is_kept {
                account_bytes(&mut self.text, section.range().len(), limits)?;
            }
        }
        let columns = columns_of(root);
        // A link makes a cell where there is none.
        let mut linked = self.linked_cells(root, rels, limits)?;
        let mut formulas: HashMap<u32, SharedFormulaDef> = HashMap::new();
        // Cells that share a formula which comes after them. Excel writes none like that.
        let mut waiting = Vec::new();
        let mut next_row: u32 = 0;
        let mut see = |row: Node<'_, '_>| -> Result<()> {
            if row.tag_name().name() != "row" {
                return Ok(());
            }
            let row_index = row.attribute("r").and_then(|r| r.parse::<u32>().ok());
            let row_index = row_index.map_or(next_row, |r| r.saturating_sub(1));
            next_row = row_index.saturating_add(1);
            if row_index > limits.max_row_index {
                return Err(too_far(row_index, 0));
            }
            let row_style = row.attribute("s").and_then(|s| s.parse::<usize>().ok());
            let mut next_col: u32 = 0;
            for node in elements(row).filter(|n| n.tag_name().name() == "c") {
                let (r, c) = match node.attribute("r") {
                    Some(place) => parse_cell_ref(place).ok_or_else(|| {
                        JadawelError::MalformedContent("invalid cell reference".into())
                    })?,
                    None => (row_index, next_col),
                };
                next_col = c.saturating_add(1);
                if r > limits.max_row_index || c > limits.max_col_index {
                    return Err(too_far(r, c));
                }
                let readings = &mut Readings::default();
                let text = &mut self.text;
                // Without the shared strings, their cells look empty.
                let (cell, waits_for) = parse_cell_node(
                    node,
                    r,
                    c,
                    &[],
                    readings,
                    &[],
                    &[],
                    date_1904,
                    &mut formulas,
                    text,
                    limits,
                )?;
                if let Some(index) = waits_for {
                    waiting.push((r, c, index));
                }
                let is_kept = !cell.value.is_empty()
                    || cell.formula.is_some()
                    || cell.style_id != 0
                    || waits_for.is_some()
                    || has_string(node, self.strings)
                    || has_data_table(node, (r, c))
                    || row_style.unwrap_or_else(|| style_of(&columns, c)) != 0;
                if is_kept {
                    self.cells += 1;
                    if self.cells > limits.max_materialized_cells {
                        return Err(too_many_cells(limits));
                    }
                    linked.remove(&(r, c));
                }
            }
            Ok(())
        };
        if let Some(data) = child(root, "sheetData") {
            sheet.each(data, &mut see)?;
        }
        for (row, col, index) in waiting {
            if let Some(formula) = formulas.get(&index) {
                account_bytes(&mut self.text, formula.at(row, col).len(), limits)?;
            }
        }
        self.cells = self.cells.saturating_add(linked.len());
        if self.cells > limits.max_materialized_cells {
            return Err(too_many_cells(limits));
        }
        Ok(tables)
    }

    /// The cells that have a link. There are never more than the reader visits.
    fn linked_cells(
        &mut self,
        root: Node<'_, '_>,
        rels: &HashMap<String, RelEntry>,
        limits: &SecurityLimits,
    ) -> Result<HashSet<(u32, u32)>> {
        let mut cells = HashSet::new();
        let mut targets = HashMap::new();
        let links = child(root, "hyperlinks").into_iter().flat_map(elements);
        for node in links.filter(|n| n.tag_name().name() == "hyperlink") {
            let link = read_link(node, rels, &mut targets, &mut self.text, limits)?;
            let Some((range, _)) = link else {
                continue;
            };
            let last_row = range.end_row.min(limits.max_row_index);
            let last_col = range.end_col.min(limits.max_col_index);
            let room = MAX_HYPERLINK_CELL_VISITS.saturating_sub(self.link_visits);
            let places = (range.start_row..=last_row)
                .flat_map(|row| (range.start_col..=last_col).map(move |col| (row, col)))
                .take(MAX_HYPERLINK_RANGE_CELLS.min(room));
            for place in places {
                self.link_visits += 1;
                cells.insert(place);
            }
        }
        Ok(cells)
    }
}

fn too_far(row: u32, col: u32) -> JadawelError {
    JadawelError::SecurityLimit(format!("cell ({row}, {col}) exceeds coordinate limits"))
}

fn columns_of(root: Node<'_, '_>) -> Vec<Column> {
    let columns = child(root, "cols").into_iter().flat_map(elements);
    let number = |node: Node<'_, '_>, name: &str| node.attribute(name)?.parse::<u32>().ok();
    columns
        .filter_map(|node| {
            Some(Column {
                first: number(node, "min")?.saturating_sub(1),
                last: number(node, "max")?.saturating_sub(1),
                style: number(node, "style").unwrap_or(0) as usize,
            })
        })
        .collect()
}

/// The format that a column gives to cells without one, or zero.
fn style_of(columns: &[Column], col: u32) -> usize {
    let mut columns = columns.iter().rev();
    let column = columns.find(|column| (column.first..=column.last).contains(&col));
    column.map_or(0, |column| column.style)
}

/// Whether a cell has one of the shared strings.
fn has_string(cell: Node<'_, '_>, strings: usize) -> bool {
    let index = || child(cell, "v")?.text()?.trim().parse::<usize>().ok();
    cell.attribute("t") == Some("s") && index().is_some_and(|index| index < strings)
}

fn has_data_table(cell: Node<'_, '_>, at: (u32, u32)) -> bool {
    elements(cell)
        .find(|n| n.has_tag_name("f") && n.attribute("t") == Some("dataTable"))
        .is_some_and(|n| crate::what_if::DataTable::read(n, at).is_some())
}
