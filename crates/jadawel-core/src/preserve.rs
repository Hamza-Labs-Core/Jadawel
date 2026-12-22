//! Write value edits into the source package. Refuse any change we cannot
//! account for, so the editor can offer a copy before rebuilding.
use crate::{
    model::{parse_cell_ref, Cell, CellValue},
    parse_bytes,
    write::col_index_to_letters,
    SecurityLimits, Workbook,
};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
    ops::Range,
};

pub fn edited_package(input: &[u8], edited: &Workbook) -> Option<Vec<u8>> {
    let limits = SecurityLimits::default();
    let old = parse_bytes(input, Some(&edited.title), &limits).ok()?;
    if old.sheets.len() != edited.sheets.len()
        || !old.ignored_active_parts.is_empty()
        || !old.truncation_warnings.is_empty()
    {
        return None;
    }
    if &old == edited {
        return Some(input.to_vec());
    }
    let mut changes = BTreeMap::new();
    for (i, (before, after)) in old.sheets.iter().zip(&edited.sheets).enumerate() {
        if before.name != after.name || before.cells.keys().any(|k| !after.cells.contains_key(k)) {
            return None;
        }
        let mut rows = BTreeMap::new();
        for (&(r, c), cell) in &after.cells {
            let previous = before.cells.get(&(r, c));
            if previous == Some(cell) {
                continue;
            }
            if cell.formula.is_some()
                || cell.hyperlink.is_some()
                || cell.array_range.is_some()
                || previous.is_some_and(|v| {
                    v.formula.is_some()
                        || v.array_range.is_some()
                        || v.hyperlink.is_some()
                        || matches!(v.value, CellValue::RichText(_))
                })
            {
                return None;
            }
            rows.entry(r).or_insert_with(BTreeMap::new).insert(c, cell);
        }
        if !rows.is_empty() {
            changes.insert(format!("xl/worksheets/sheet{}.xml", i + 1), (rows, after));
        }
    }
    let mut src = zip::ZipArchive::new(Cursor::new(input)).ok()?;
    let mut dst = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut entry = src.by_index(i).ok()?;
        let name = entry.name().ok()?.into_owned();
        if name.starts_with("_xmlsignatures/") {
            return None;
        }
        if let Some((rows, sheet)) = changes.remove(&name) {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).ok()?;
            let updated = patch(xml.strip_prefix('\u{feff}').unwrap_or(&xml), rows, sheet)?;
            dst.start_file(name, zip::write::SimpleFileOptions::default())
                .ok()?;
            dst.write_all(updated.as_bytes()).ok()?;
        } else {
            dst.raw_copy_file(entry).ok()?;
        }
    }
    if !changes.is_empty() {
        return None;
    }
    let out = dst.finish().ok()?.into_inner();
    // This also catches nonstandard sheet paths, style edits, changes to
    // structure and stale formula caches. Never publish a partial projection.
    let reopened = parse_bytes(&out, Some(&edited.title), &limits).ok()?;
    (&reopened == edited).then_some(out)
}

type Rows<'a> = BTreeMap<u32, BTreeMap<u32, &'a Cell>>;
fn patch(xml: &str, mut rows: Rows<'_>, sheet: &crate::Sheet) -> Option<String> {
    let doc = crate::security::parse_xml_safe("worksheet", xml, &SecurityLimits::default()).ok()?;
    let root = doc.root_element();
    let data = root.children().find(|n| n.has_tag_name("sheetData"))?;
    if data.default_namespace() != data.tag_name().namespace() {
        return None;
    }
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    let closing = |node: roxmltree::Node<'_, '_>| {
        let span = node.range();
        let text = &xml[span.clone()];
        Some(span.start + text.rfind("</")?)
    };
    if let Some(dim) = root.children().find(|n| n.has_tag_name("dimension")) {
        let attr = dim.attribute_node("ref")?;
        let range = attr.range_value();
        let end = attr.value().split(':').next_back()?;
        let (r, c) = parse_cell_ref(end)?;
        if r < sheet.max_row || c < sheet.max_col {
            replacements.push((
                range,
                format!(
                    "A1:{}{}",
                    col_index_to_letters(c.max(sheet.max_col)),
                    r.max(sheet.max_row) + 1
                ),
            ));
        }
    }
    let mut insert_rows = |rows: &mut Rows<'_>, limit: u32, pos: usize| -> Option<()> {
        while rows.first_key_value().is_some_and(|(&r, _)| r < limit) {
            let (r, cols) = rows.pop_first()?;
            let mut s = format!("<row r=\"{}\">", r + 1);
            for (c, cell) in cols {
                s.push_str(&encode(r, c, cell)?);
            }
            s.push_str("</row>");
            replacements.push((pos..pos, s));
        }
        Some(())
    };
    let mut cell_changes = Vec::new();
    for row in data.children().filter(|n| n.has_tag_name("row")) {
        let r = row.attribute("r")?.parse::<u32>().ok()?.checked_sub(1)?;
        insert_rows(&mut rows, r, row.range().start)?;
        let Some(mut cols) = rows.remove(&r) else {
            continue;
        };
        for cell in row.children().filter(|n| n.has_tag_name("c")) {
            let (_, col) = parse_cell_ref(cell.attribute("r")?)?;
            while cols.first_key_value().is_some_and(|(&c, _)| c <= col) {
                let (c, new) = cols.pop_first()?;
                let span = cell.range();
                let end =
                    if col == c {
                        if cell.attributes().any(|a| {
                            a.namespace().is_some() || !matches!(a.name(), "t" | "s" | "r")
                        }) || cell.descendants().skip(1).any(|n| {
                            !n.is_text()
                                && (!n.is_element()
                                    || !matches!(n.tag_name().name(), "v" | "is" | "t")
                                    || n.tag_name().namespace() != cell.tag_name().namespace()
                                    || n.attributes().any(|a| a.name() != "space"))
                        }) {
                            return None;
                        }
                        span.end
                    } else {
                        span.start
                    };
                cell_changes.push((span.start..end, encode(r, c, new)?));
            }
        }
        for (c, new) in cols {
            let pos = closing(row)?;
            cell_changes.push((pos..pos, encode(r, c, new)?));
        }
    }
    if !rows.is_empty() {
        insert_rows(&mut rows, u32::MAX, closing(data)?)?;
    }
    replacements.extend(cell_changes);
    replacements.sort_by_key(|(range, _)| range.start);
    let mut result = String::new();
    let mut at = 0;
    for (span, s) in replacements {
        result.push_str(xml.get(at..span.start)?);
        result.push_str(&s);
        at = span.end;
    }
    result.push_str(&xml[at..]);
    Some(result)
}
fn encode(row: u32, col: u32, cell: &Cell) -> Option<String> {
    let address = format!("{}{}", col_index_to_letters(col), row + 1);
    let value = match &cell.value {
        CellValue::Text(v) => format!(
            r#"t="inlineStr"><is><t xml:space="preserve">{}</t></is>"#,
            v.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        ),
        CellValue::Number(n) => format!(r#"t="n"><v>{n}</v>"#),
        CellValue::Bool(b) => format!(r#"t="b"><v>{}</v>"#, u8::from(*b)),
        _ => return None,
    };
    Some(format!(
        r#"<c r="{address}" s="{}" {value}</c>"#,
        cell.style_id
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EditSession;
    #[test]
    fn preserve_parts_and_sheet_extensions() {
        let mut session = EditSession::new_blank(false);
        session.set_cell_input(0, 0, 0, "one").unwrap();
        let first = crate::write_xlsx(session.workbook()).unwrap();
        let mut src = zip::ZipArchive::new(Cursor::new(first)).unwrap();
        let mut dst = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        let extension = r#"<conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>A1&gt;0</formula></cfRule></conditionalFormatting><extLst><ext uri="test"><sparklineGroups/></ext></extLst>"#;
        for i in 0..src.len() {
            let mut file = src.by_index(i).unwrap();
            if file.name().unwrap() == "xl/worksheets/sheet1.xml" {
                let mut xml = String::new();
                file.read_to_string(&mut xml).unwrap();
                dst.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
                dst.write_all(
                    xml.replace("</worksheet>", &format!("{extension}</worksheet>"))
                        .as_bytes(),
                )
                .unwrap();
            } else {
                dst.raw_copy_file(file).unwrap();
            }
        }
        for path in ["customXml/item1.xml", "xl/slicers/slicer1.xml"] {
            dst.start_file(path, opts).unwrap();
            dst.write_all(b"<unknown/>").unwrap();
        }
        let input = dst.finish().unwrap().into_inner();
        let mut session =
            EditSession::open(&input, Some("test.xlsx"), &Default::default()).unwrap();
        session.set_cell_input(0, 20, 10, "change").unwrap();
        let saved = edited_package(&input, session.workbook()).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(saved)).unwrap();
        for path in [
            "customXml/item1.xml",
            "xl/slicers/slicer1.xml",
            "xl/worksheets/sheet1.xml",
        ] {
            let mut text = String::new();
            zip.by_name(path)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            if path.contains("sheet1") {
                assert!(text.contains(extension) && text.contains("change"));
            } else {
                assert_eq!(text, "<unknown/>");
            }
        }
        session.add_sheet("New", false).unwrap();
        assert!(edited_package(&input, session.workbook()).is_none());
    }
}
