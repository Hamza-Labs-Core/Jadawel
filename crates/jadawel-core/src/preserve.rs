//! Write value edits into the source package. Refuse any change we cannot
//! account for, so the editor can offer a copy before rebuilding.
use crate::{
    model::{parse_cell_ref, Cell, CellValue},
    parse_bytes,
    security::{parse_xml_safe, resolve_ooxml_target},
    write::col_index_to_letters,
    SecurityLimits, Sheet, Workbook,
};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
    ops::Range,
};

const RELS: &str = "xl/_rels/workbook.xml.rels";
const TYPES: &str = "[Content_Types].xml";
const CALC_CHAIN: &str = "xl/calcChain.xml";

/// The source file with the edited cells in place and every other part as it
/// was. `None` when the edits touch anything else. The result has been read
/// back and holds exactly the edited workbook.
pub fn edited_package(input: &[u8], edited: &Workbook) -> Option<Vec<u8>> {
    let limits = SecurityLimits::default();
    let old = parse_bytes(input, Some(&edited.title), &limits).ok()?;
    if old.sheets.len() != edited.sheets.len()
        || old.styles != edited.styles
        || !old.ignored_active_parts.is_empty()
        || !old.truncation_warnings.is_empty()
    {
        return None;
    }
    if &old == edited {
        return Some(input.to_vec());
    }
    let mut src = zip::ZipArchive::new(Cursor::new(input)).ok()?;
    let paths = sheet_paths(&mut src)?;
    if paths.len() != old.sheets.len() {
        return None;
    }
    let mut changes = BTreeMap::new();
    let mut formulas_changed = false;
    for ((before, after), path) in old.sheets.iter().zip(&edited.sheets).zip(paths) {
        if before.name != after.name {
            return None;
        }
        let mut rows = Rows::new();
        for (&(r, c), cell) in &after.cells {
            let previous = before.cells.get(&(r, c));
            if previous == Some(cell) {
                continue;
            }
            let link = previous.and_then(|p| p.hyperlink.as_ref());
            let array = previous.and_then(|p| p.array_range);
            let formula = previous.and_then(|p| p.formula.as_ref());
            if cell.hyperlink.as_ref() != link || cell.array_range != array {
                return None;
            }
            let same_formula = cell.formula.as_ref() == formula;
            formulas_changed |= !same_formula;
            let change = Change::Set { cell, same_formula };
            rows.entry(r).or_default().insert(c, change);
        }
        for (&(r, c), cell) in &before.cells {
            if !after.cells.contains_key(&(r, c)) {
                formulas_changed |= cell.formula.is_some();
                rows.entry(r).or_default().insert(c, Change::Remove);
            }
        }
        if !rows.is_empty() {
            changes.insert(path, (rows, after));
        }
    }
    // The calculation order names every formula cell. Excel makes a new one,
    // but calls a file damaged when the order names a cell without a formula.
    let drop_chain = formulas_changed && src.by_name(CALC_CHAIN).is_ok();
    let mut dst = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut entry = src.by_index(i).ok()?;
        let name = entry.name().ok()?.into_owned();
        if name.starts_with("_xmlsignatures/") {
            return None;
        }
        if drop_chain && name == CALC_CHAIN {
            continue;
        }
        let change = changes.remove(&name);
        if change.is_none() && !(drop_chain && (name == RELS || name == TYPES)) {
            dst.raw_copy_file(entry).ok()?;
            continue;
        }
        let mut xml = String::new();
        entry.read_to_string(&mut xml).ok()?;
        let xml = xml.strip_prefix('\u{feff}').unwrap_or(&xml);
        let updated = match change {
            Some((rows, sheet)) => patch(xml, rows, sheet)?,
            None => without_calc_chain(xml)?,
        };
        dst.start_file(name, zip::write::SimpleFileOptions::default())
            .ok()?;
        dst.write_all(updated.as_bytes()).ok()?;
    }
    if !changes.is_empty() {
        return None;
    }
    let out = dst.finish().ok()?.into_inner();
    // This also catches style edits, changes to structure and stale formula
    // caches. Never publish a partial projection.
    let reopened = parse_bytes(&out, Some(&edited.title), &limits).ok()?;
    (&reopened == edited).then_some(out)
}

/// The part of each sheet, in the order of the workbook.
fn sheet_paths(src: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Option<Vec<String>> {
    let mut read = |name: &str| {
        let mut text = String::new();
        src.by_name(name).ok()?.read_to_string(&mut text).ok()?;
        Some(text)
    };
    let (book, rels) = (read("xl/workbook.xml")?, read(RELS)?);
    let limits = SecurityLimits::default();
    let clean = |xml: &'_ str| xml.strip_prefix('\u{feff}').unwrap_or(xml).to_owned();
    let (book, rels) = (clean(&book), clean(&rels));
    let book = parse_xml_safe("xl/workbook.xml", &book, &limits).ok()?;
    let rels = parse_xml_safe(RELS, &rels, &limits).ok()?;
    let sheets = book
        .root_element()
        .children()
        .find(|n| n.tag_name().name() == "sheets")?;
    sheets
        .children()
        .filter(|n| n.is_element())
        .map(|sheet| {
            let id = sheet.attributes().find(|a| a.name() == "id")?.value();
            let target = rels
                .root_element()
                .children()
                .find(|n| n.attribute("Id") == Some(id))
                .filter(|n| n.attribute("TargetMode") != Some("External"))?
                .attribute("Target")?;
            resolve_ooxml_target("xl", target).ok()
        })
        .collect()
}

/// The relationships or content types without their line on calculation order.
fn without_calc_chain(xml: &str) -> Option<String> {
    let doc = parse_xml_safe("package", xml, &SecurityLimits::default()).ok()?;
    let mut out = xml.to_owned();
    let mut spans: Vec<_> = doc
        .root_element()
        .children()
        .filter(|n| {
            n.attribute("PartName") == Some("/xl/calcChain.xml")
                || n.attribute("Type")
                    .is_some_and(|t| t.ends_with("/calcChain"))
        })
        .map(|n| n.range())
        .collect();
    spans.sort_by_key(|span| std::cmp::Reverse(span.start));
    for span in spans {
        out.replace_range(span, "");
    }
    Some(out)
}

enum Change<'a> {
    Set { cell: &'a Cell, same_formula: bool },
    Remove,
}
type Rows<'a> = BTreeMap<u32, BTreeMap<u32, Change<'a>>>;

fn patch(xml: &str, mut rows: Rows<'_>, sheet: &Sheet) -> Option<String> {
    let doc = parse_xml_safe("worksheet", xml, &SecurityLimits::default()).ok()?;
    let root = doc.root_element();
    let data = root.children().find(|n| n.has_tag_name("sheetData"))?;
    if data.default_namespace() != data.tag_name().namespace() {
        return None;
    }
    let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
    // What is added goes last in the element, which may be written `<row/>`.
    let append = |node: roxmltree::Node<'_, '_>, added: String| {
        let span = node.range();
        let text = &xml[span.clone()];
        if text.ends_with("/>") {
            let name = &text[1..text.find([' ', '\t', '\r', '\n', '/'])?];
            return Some((span.end - 2..span.end, format!(">{added}</{name}>")));
        }
        let at = span.start + text.rfind("</")?;
        Some((at..at, added))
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
    let new_rows = |rows: &mut Rows<'_>, limit: u32| -> Option<String> {
        let mut s = String::new();
        while rows.first_key_value().is_some_and(|(&r, _)| r < limit) {
            let (r, cols) = rows.pop_first()?;
            s.push_str(&format!("<row r=\"{}\">", r + 1));
            for (c, change) in cols {
                s.push_str(&encode(r, c, &change, None)?);
            }
            s.push_str("</row>");
        }
        Some(s)
    };
    let mut cell_changes = Vec::new();
    for row in data.children().filter(|n| n.has_tag_name("row")) {
        let r = row.attribute("r")?.parse::<u32>().ok()?.checked_sub(1)?;
        let start = row.range().start;
        cell_changes.push((start..start, new_rows(&mut rows, r)?));
        let Some(mut cols) = rows.remove(&r) else {
            continue;
        };
        for cell in row.children().filter(|n| n.has_tag_name("c")) {
            let (_, col) = parse_cell_ref(cell.attribute("r")?)?;
            while cols.first_key_value().is_some_and(|(&c, _)| c <= col) {
                let (c, new) = cols.pop_first()?;
                let span = cell.range();
                if col != c {
                    cell_changes.push((span.start..span.start, encode(r, c, &new, None)?));
                    continue;
                }
                let formula = checked_formula(cell, &new, xml)?;
                cell_changes.push((span, encode(r, c, &new, formula)?));
            }
        }
        let mut added = String::new();
        for (c, new) in cols {
            added.push_str(&encode(r, c, &new, None)?);
        }
        if !added.is_empty() {
            cell_changes.push(append(row, added)?);
        }
    }
    if !rows.is_empty() {
        cell_changes.push(append(data, new_rows(&mut rows, u32::MAX)?)?);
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

/// The source text of a formula that stays, once the cell is known to hold
/// nothing the change would lose.
fn checked_formula<'a>(
    cell: roxmltree::Node<'_, '_>,
    change: &Change<'_>,
    xml: &'a str,
) -> Option<Option<&'a str>> {
    let known = cell
        .attributes()
        .all(|a| a.namespace().is_none() && matches!(a.name(), "t" | "s" | "r"));
    let mut formula = None;
    for node in cell.children() {
        if node.is_text() && node.text().is_some_and(|t| t.trim().is_empty()) {
            continue;
        }
        if !node.is_element() || node.tag_name().namespace() != cell.tag_name().namespace() {
            return None;
        }
        match node.tag_name().name() {
            "f" => formula = Some(node),
            "v" => {}
            // Phonetic guides and formatted runs are more than their text.
            "is" if node.descendants().skip(1).all(|n| {
                n.is_text()
                    || (n.tag_name().name() == "t" && n.attributes().all(|a| a.name() == "space"))
            }) => {}
            _ => return None,
        }
    }
    if !known {
        return None;
    }
    let keeps = matches!(
        change,
        Change::Set {
            same_formula: true,
            ..
        }
    );
    match formula {
        Some(node) if keeps => Some(Some(&xml[node.range()])),
        // Other cells read an array, a data table or a shared formula from here.
        Some(node)
            if matches!(node.attribute("t"), Some("array" | "dataTable"))
                || (node.attribute("t") == Some("shared") && node.text().is_some()) =>
        {
            None
        }
        _ => Some(None),
    }
}

/// `kept` is the formula as the source wrote it.
fn encode(row: u32, col: u32, change: &Change<'_>, kept: Option<&str>) -> Option<String> {
    let Change::Set { cell, .. } = change else {
        return Some(String::new());
    };
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\r', "&#13;")
    };
    let formula = match (&cell.formula, kept) {
        (Some(_), Some(kept)) => kept.to_owned(),
        // Table references are spelled differently in a file.
        (Some(formula), None) if formula.contains('[') || cell.array_range.is_some() => {
            return None
        }
        (Some(formula), None) => format!("<f>{}</f>", escape(formula)),
        (None, _) => String::new(),
    };
    let (kind, value) = match &cell.value {
        CellValue::Empty => ("", String::new()),
        CellValue::Text(v) if formula.is_empty() => (
            r#" t="inlineStr""#,
            format!(r#"<is><t xml:space="preserve">{}</t></is>"#, escape(v)),
        ),
        CellValue::Text(v) => (r#" t="str""#, format!("<v>{}</v>", escape(v))),
        CellValue::Number(n) if n.is_finite() => ("", format!("<v>{n}</v>")),
        CellValue::Bool(b) => (r#" t="b""#, format!("<v>{}</v>", u8::from(*b))),
        CellValue::Error(e) => (r#" t="e""#, format!("<v>{}</v>", e.as_str())),
        CellValue::Number(_) | CellValue::RichText(_) => return None,
    };
    Some(format!(
        r#"<c r="{}{}" s="{}"{kind}>{formula}{value}</c>"#,
        col_index_to_letters(col),
        row + 1,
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

    /// A file the way Excel writes it: the second sheet of the workbook is the
    /// first part, one formula is shared, and there is a calculation order.
    fn excel_like() -> Vec<u8> {
        let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let office = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let parts = [
            (
                TYPES,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/calcChain.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml"/></Types>"#.to_owned(),
            ),
            (
                "_rels/.rels",
                format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{office}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
            ),
            (
                RELS,
                format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{office}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId2" Type="{office}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId3" Type="{office}/calcChain" Target="calcChain.xml"/></Relationships>"#),
            ),
            (
                "xl/workbook.xml",
                format!(r#"<workbook xmlns="{ns}" xmlns:r="{office}"><sheets><sheet name="Sums" sheetId="2" r:id="rId1"/><sheet name="Other" sheetId="1" r:id="rId2"/></sheets></workbook>"#),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(r#"<worksheet xmlns="{ns}"><sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData></worksheet>"#),
            ),
            (
                "xl/worksheets/sheet2.xml",
                format!(r#"<worksheet xmlns="{ns}"><sheetData><row r="1" spans="1:3"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B2" si="0">A1*2</f><v>2</v></c></row><row r="2" spans="1:3"><c r="A2"><v>3</v></c><c r="B2"><f t="shared" si="0"/><v>6</v></c><c r="C2"><f>SUM(B1:B2)</f><v>8</v></c></row></sheetData><extLst><ext uri="kept"/></extLst></worksheet>"#),
            ),
            (
                CALC_CHAIN,
                format!(r#"<calcChain xmlns="{ns}"><c r="C2" i="2"/><c r="B1" i="2"/><c r="B2" i="2"/></calcChain>"#),
            ),
        ];
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, xml) in parts {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn part(file: &[u8], name: &str) -> Option<String> {
        let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
        let mut text = String::new();
        zip.by_name(name).ok()?.read_to_string(&mut text).unwrap();
        Some(text)
    }

    #[test]
    fn a_number_behind_formulas_updates_their_results_only() {
        let input = excel_like();
        let mut session = EditSession::open(&input, None, &Default::default()).unwrap();
        session.set_cell_input(0, 0, 0, "10").unwrap();
        let out = edited_package(&input, session.workbook()).expect("kept");
        let sheet = part(&out, "xl/worksheets/sheet2.xml").unwrap();
        for kept in [
            r#"<f t="shared" ref="B1:B2" si="0">A1*2</f><v>20</v>"#,
            r#"<f t="shared" si="0"/><v>6</v>"#,
            "<f>SUM(B1:B2)</f><v>26</v>",
            r#"<ext uri="kept"/>"#,
        ] {
            assert!(sheet.contains(kept), "{kept}\n{sheet}");
        }
        for same in [CALC_CHAIN, TYPES, RELS, "xl/worksheets/sheet1.xml"] {
            assert_eq!(part(&out, same), part(&input, same), "{same}");
        }
    }

    /// Excel writes the empty sheet of a new workbook as `<sheetData/>`, and a
    /// row that only has a height as `<row/>`.
    #[test]
    fn typing_in_an_empty_sheet_or_row_keeps_the_file() {
        let input = excel_like();
        let sheet = "xl/worksheets/sheet1.xml";
        for (empty, expected) in [
            ("<sheetData/>", r#"<sheetData><row r="1"><c r="A1""#),
            (
                r#"<sheetData><row r="1" ht="30" customHeight="1" /><row r="5"/></sheetData>"#,
                r#"<row r="1" ht="30" customHeight="1" ><c r="A1""#,
            ),
        ] {
            let mut src = zip::ZipArchive::new(Cursor::new(&input)).unwrap();
            let mut dst = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for i in 0..src.len() {
                let file = src.by_index(i).unwrap();
                if file.name().unwrap() != sheet {
                    dst.raw_copy_file(file).unwrap();
                }
            }
            let xml = part(&input, sheet).unwrap();
            let (before, rest) = xml.split_once("<sheetData>").unwrap();
            let (_, after) = rest.split_once("</sheetData>").unwrap();
            dst.start_file(sheet, zip::write::SimpleFileOptions::default())
                .unwrap();
            dst.write_all(format!("{before}{empty}{after}").as_bytes())
                .unwrap();
            let file = dst.finish().unwrap().into_inner();
            let mut session = EditSession::open(&file, None, &Default::default()).unwrap();
            session.set_cell_input(1, 0, 0, "first").unwrap();
            session.set_cell_input(1, 0, 2, "same row").unwrap();
            session.set_cell_input(1, 7, 0, "below").unwrap();
            let out = edited_package(&file, session.workbook()).expect("kept");
            let saved = part(&out, sheet).unwrap();
            assert!(saved.contains(expected), "{saved}");
            assert!(saved.contains("same row") && saved.contains(r#"<row r="8">"#));
        }
    }

    #[test]
    fn new_and_cleared_formulas_drop_the_calculation_order() {
        let input = excel_like();
        let mut session = EditSession::open(&input, None, &Default::default()).unwrap();
        session.set_cell_input(1, 4, 1, "=A1&\"<é>\"").unwrap();
        session.clear_range(0, 1, 2, 1, 2).unwrap();
        let out = edited_package(&input, session.workbook()).expect("kept");
        assert!(part(&out, CALC_CHAIN).is_none());
        for name in [TYPES, RELS] {
            assert!(!part(&out, name).unwrap().contains("calcChain"), "{name}");
        }
        let other = part(&out, "xl/worksheets/sheet1.xml").unwrap();
        assert!(
            other.contains(r#"<f>A1&amp;"&lt;é&gt;"</f><v>7&lt;é&gt;</v>"#),
            "{other}"
        );
        assert!(!part(&out, "xl/worksheets/sheet2.xml")
            .unwrap()
            .contains("SUM"));
        // The next save starts from this one, and undo leads back to it.
        assert!(session.undo());
        assert!(edited_package(&out, session.workbook()).is_some());
    }

    #[test]
    fn the_cell_other_formulas_share_is_not_rewritten() {
        let input = excel_like();
        let mut session = EditSession::open(&input, None, &Default::default()).unwrap();
        session.set_cell_input(0, 0, 1, "5").unwrap();
        assert!(edited_package(&input, session.workbook()).is_none());
        let mut session = EditSession::open(&input, None, &Default::default()).unwrap();
        session.set_cell_input(0, 1, 1, "5").unwrap();
        assert!(edited_package(&input, session.workbook()).is_some());
    }
}
