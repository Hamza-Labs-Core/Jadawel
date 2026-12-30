// SPDX-License-Identifier: MPL-2.0
//! Whether a large workbook that was just saved opens again. Reading it to find out would make
//! a second workbook with millions of cells while the first one is there, so its cells are
//! only counted, a few rows at a time.
use roxmltree::Node;

use super::{child, elements};
use crate::error::Result;
use crate::parser::pieces::{self, Pieces};
use crate::parser::xlsx::MAX_HYPERLINK_CELL_VISITS;
use crate::security::{SafeZip, SecurityLimits};

/// What the cells and strings of a workbook take when it is opened.
#[derive(Default)]
struct Load {
    cells: usize,
    /// Bytes of text.
    text: usize,
    strings: usize,
    /// Bytes of everything else that may be kept.
    others: usize,
    has_links: bool,
    /// Something is there whose size only the reader knows.
    is_unclear: bool,
}

/// Whether the workbook fits into the limits for sure. If not, only reading it tells.
pub(super) fn fits(bytes: &[u8], limits: &SecurityLimits) -> Result<bool> {
    let mut zip = SafeZip::open(bytes, limits.clone())?;
    let mut load = Load::default();
    let mut unpacked = 0u64;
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
        if lower == "xl/sharedstrings.xml" {
            let strings = Pieces::from_zip(&mut zip, &name, pieces::is_shared_string, limits)?;
            if let Some(strings) = strings {
                load.strings(&strings)?;
            }
        } else if lower.starts_with("xl/worksheets/") && lower.ends_with(".xml") {
            let sheet = Pieces::from_zip(&mut zip, &name, pieces::is_sheet_row, limits)?;
            if let Some(sheet) = sheet {
                load.sheet(&sheet)?;
            }
        } else if part.size <= most {
            // The cells of a linked workbook take more than their text.
            let size = usize::try_from(part.size).unwrap_or(usize::MAX);
            load.others = load.others.saturating_add(size.saturating_mul(4));
        } else {
            load.is_unclear = true;
        }
    }
    let links = match load.has_links {
        true => MAX_HYPERLINK_CELL_VISITS,
        false => 0,
    };
    let fits = !load.is_unclear
        && unpacked <= limits.max_total_uncompressed_bytes
        && load.strings <= limits.max_shared_strings
        && load.cells.saturating_add(links) <= limits.max_materialized_cells
        && load.text.saturating_add(load.others) <= limits.max_materialized_bytes;
    tracing::debug!(
        bytes = bytes.len(),
        unpacked,
        cells = load.cells,
        strings = load.strings,
        text = load.text,
        fits,
        "looked at a large workbook that was saved"
    );
    Ok(fits)
}

impl Load {
    fn strings(&mut self, strings: &Pieces<'_>) -> Result<()> {
        let doc = strings.document()?;
        strings.each(doc.root_element(), &mut |item| {
            self.strings += 1;
            self.text = self.text.saturating_add(size_of(item));
            Ok(())
        })
    }

    fn sheet(&mut self, sheet: &Pieces<'_>) -> Result<()> {
        let doc = sheet.document()?;
        let root = doc.root_element();
        let around = doc.input_text().len();
        self.others = self.others.saturating_add(around.saturating_mul(2));
        self.has_links |= child(root, "hyperlinks").is_some();
        let Some(data) = child(root, "sheetData") else {
            return Ok(());
        };
        sheet.each(data, &mut |row| {
            for cell in elements(row).filter(|n| n.tag_name().name() == "c") {
                self.cells += 1;
                self.cell(cell);
            }
            Ok(())
        })
    }

    fn cell(&mut self, cell: Node<'_, '_>) {
        for part in elements(cell) {
            let text = part.text().unwrap_or_default().trim();
            let size = match (part.tag_name().name(), cell.attribute("t").unwrap_or("n")) {
                ("f", _) => {
                    // The reader writes a shared formula out for each cell.
                    self.is_unclear |= part.attribute("t") == Some("shared");
                    text.len()
                }
                ("is", _) => size_of(part),
                ("v", "s" | "b" | "e") => 0,
                ("v", "n") if text.parse::<f64>().is_ok_and(f64::is_finite) => 0,
                ("v", _) => part.text().map_or(0, str::len),
                _ => 0,
            };
            self.text = self.text.saturating_add(size);
        }
    }
}

/// The bytes of a text, or of all its XML if it has formats.
fn size_of(text: Node<'_, '_>) -> usize {
    if text.descendants().any(|n| n.tag_name().name() == "rPr") {
        return text.range().len();
    }
    let parts = text.descendants().filter(Node::is_text);
    parts.filter_map(|n| n.text()).map(str::len).sum()
}
