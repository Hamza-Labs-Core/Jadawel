// SPDX-License-Identifier: MPL-2.0
//! External workbook caches. Targets are display data only.
use crate::model::{parse_cell_ref, CellError, CellValue, Workbook};
use crate::security::{parse_xml_safe, SecurityLimits};
use crate::xml_text::{from_file, to_file};
use std::collections::HashMap;

#[derive(Debug)]
pub(crate) struct Link {
    pub path: String,
    pub rels_path: String,
    pub xml: String,
    pub rels: String,
    pub target: String,
    pub sheets: Vec<String>,
    pub cells: HashMap<(usize, u32, u32), CellValue>,
}

fn decoded(target: &str) -> String {
    let target = target.strip_prefix("file://").unwrap_or(target);
    let mut bytes = Vec::new();
    let mut rest = target.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        rest = tail;
        if first == b'%' && tail.len() >= 2 {
            if let Some(n) = std::str::from_utf8(&tail[..2])
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
            {
                bytes.push(n);
                rest = &tail[2..];
                continue;
            }
        }
        bytes.push(first);
    }
    String::from_utf8(bytes).unwrap_or_else(|_| target.to_owned())
}

impl Workbook {
    /// Display names in the one-based order used by Excel formulas.
    pub fn linked_files(&self) -> Vec<String> {
        self.links
            .iter()
            .map(|link| decoded(&link.target))
            .collect()
    }

    pub(crate) fn link_values(&self, raw: &str, limit: usize) -> Option<Vec<CellValue>> {
        let (index, reference) = raw.strip_prefix('[')?.split_once(']')?;
        let link = self
            .links
            .get(index.parse::<usize>().ok()?.checked_sub(1)?)?;
        let (name, address) = reference.rsplit_once('!')?;
        let sheet = link
            .sheets
            .iter()
            .position(|s| s.eq_ignore_ascii_case(name))?;
        let (start, end) = address.split_once(':').unwrap_or((address, address));
        let (r, c) = parse_cell_ref(start)?;
        let (last, right) = parse_cell_ref(end)?;
        let count = (last.checked_sub(r)? + 1).checked_mul(right.checked_sub(c)? + 1)?;
        if count as usize > limit {
            return None;
        }
        let mut values = Vec::new();
        for row in r..=last {
            for col in c..=right {
                values.push(link.cells.get(&(sheet, row, col))?.clone());
            }
        }
        Some(values)
    }
}

pub(crate) fn value(kind: &str, text: &str) -> Option<CellValue> {
    Some(match kind {
        "n" => CellValue::Number(text.parse::<f64>().ok().filter(|n| n.is_finite())?),
        "b" => CellValue::Bool(matches!(text, "1" | "true")),
        "e" => CellValue::Error(CellError::from_code(text)?),
        "str" | "s" => CellValue::text(from_file(text).into_owned()),
        _ => return None,
    })
}

impl Link {
    /// Replace cached cells only. Never change the relationship or its destination.
    pub(crate) fn updated(&self, source: &Workbook) -> Option<Self> {
        let limits = SecurityLimits::default();
        let doc = parse_xml_safe(&self.path, &self.xml, &limits).ok()?;
        let mut xml = String::new();
        let mut offset = if self.xml.starts_with('\u{feff}') {
            3
        } else {
            0
        };
        xml.push_str(&self.xml[..offset]);
        let mut cells = HashMap::new();
        for data in doc.descendants().filter(|n| n.has_tag_name("sheetData")) {
            let id = data.attribute("sheetId")?.parse::<usize>().ok()?;
            let sheet = &source.sheets[source.sheet_index_by_name(self.sheets.get(id)?)?];
            for node in data.descendants().filter(|n| n.has_tag_name("cell")) {
                let address = node.attribute("r")?;
                let (row, col) = parse_cell_ref(address)?;
                let v = sheet
                    .get_cell(row, col)
                    .map(|c| c.value.clone())
                    .unwrap_or_default();
                let (kind, text) = match &v {
                    CellValue::Empty => ("n", String::new()),
                    CellValue::Bool(b) => ("b", u8::from(*b).to_string()),
                    CellValue::Number(n) => ("n", n.to_string()),
                    CellValue::Error(e) => ("e", e.as_str().to_owned()),
                    _ => ("str", v.to_plain_string()),
                };
                cells.insert((id, row, col), v);
                let prefix = node
                    .lookup_prefix(node.tag_name().namespace()?)
                    .map(|p| format!("{p}:"))
                    .unwrap_or_default();
                xml.push_str(self.xml.get(offset..node.range().start)?);
                let text = crate::table_xml::escape_xml_text(&to_file(&text));
                xml.push_str(&format!(
                    r#"<{prefix}cell r="{address}" t="{kind}"><{prefix}v>{text}</{prefix}v></{prefix}cell>"#
                ));
                offset = node.range().end;
                if xml.len() as u64 > limits.max_entry_uncompressed_bytes {
                    return None;
                }
            }
        }
        if cells.is_empty() {
            return None;
        }
        xml.push_str(&self.xml[offset..]);
        parse_xml_safe(&self.path, &xml, &limits).ok()?;
        Some(Self {
            xml,
            cells,
            path: self.path.clone(),
            rels_path: self.rels_path.clone(),
            rels: self.rels.clone(),
            target: self.target.clone(),
            sheets: self.sheets.clone(),
        })
    }
}
