// SPDX-License-Identifier: MPL-2.0
//! Regression tests for all independent review findings on PR #53 (worksheet tables)
//! plus a deterministic randomized-edit property test with full OOXML package verification.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use jadawel_core::edit::{EditSession, OPAQUE_TABLE_COLLISION_PREFIX};
use jadawel_core::model::{CellValue, ChartKind, ChartModel, ChartSeries, MergedRange};
use jadawel_core::table::{
    effective_cell_style, resolve_builtin_excel_table_style, validate_table_name,
    TableCreateOptions, TableOptionsPatch, TableStyleCache,
};
use jadawel_core::table_xml::{
    escape_sref_item, parse_sref_items, rewrite_structured_refs_in_formula, unescape_sref_item,
    SrefItem, StructuredRefRewrite,
};
use jadawel_core::write::write_xlsx;
use jadawel_core::{parse_bytes, SecurityLimits};

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cursor.into_inner()
}

fn read_zip_parts(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut map = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        if entry.is_dir() {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).unwrap();
        let name = entry.name().unwrap().into_owned();
        map.insert(name, buf);
    }
    map
}

/// Build an Excel-realistic workbook with `xr:uid`, `xr3:uid`, `<autoFilter>` + `<filterColumn>`,
/// `<sortState>`, `<calculatedColumnFormula>`, `<extLst>`, `table1.xml.rels` -> `meta.xml`,
/// cross-sheet structured references, workbook `definedName`, and sheet `localName`.
fn build_rich_excel_table_xlsx() -> Vec<u8> {
    let ct = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/tables/table1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"/>
  <Override PartName="/xl/tables/meta.xml" ContentType="application/vnd.example.table-meta+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>"#;

    let core_props = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Sales Report</dc:title>
</cp:coreProperties>"#;

    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Data" sheetId="1" r:id="rId1"/>
    <sheet name="Summary" sheetId="2" r:id="rId2"/>
  </sheets>
  <definedNames>
    <definedName name="GrandTotal">SUM(Sales[Total])</definedName>
    <definedName name="LocalQty" localSheetId="0">SUM(Sales[Qty])</definedName>
  </definedNames>
</workbook>"#;

    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>
  <cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellXfs>
  <dxfs count="1"><dxf><numFmt numFmtId="164" formatCode="$#,##0.00"/><font><b/></font></dxf></dxfs>
</styleSheet>"#;

    let sheet1_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetData>
    <row r="2">
      <c r="B2" t="inlineStr"><is><t>Item</t></is></c>
      <c r="C2" t="inlineStr"><is><t>Qty</t></is></c>
      <c r="D2" t="inlineStr"><is><t> Cost </t></is></c>
      <c r="E2" t="inlineStr"><is><t>Total</t></is></c>
    </row>
    <row r="3">
      <c r="B3" t="inlineStr"><is><t>Apple</t></is></c>
      <c r="C3"><v>4</v></c>
      <c r="D3"><v>2.5</v></c>
      <c r="E3"><f>[@Qty]*[@[ Cost ]]</f><v>10</v></c>
    </row>
    <row r="4">
      <c r="B4" t="inlineStr"><is><t>Pear</t></is></c>
      <c r="C4"><v>3</v></c>
      <c r="D4"><v>5</v></c>
      <c r="E4"><f>[@Qty]*[@[ Cost ]]</f><v>15</v></c>
    </row>
    <row r="5">
      <c r="B5" t="inlineStr"><is><t>Total</t></is></c>
      <c r="E5"><f>SUBTOTAL(109,[Total])</f><v>25</v></c>
    </row>
  </sheetData>
  <tableParts count="1"><tablePart r:id="rId1"/></tableParts>
</worksheet>"#;

    let sheet1_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/>
</Relationships>"#;

    let sheet2_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1"><f>SUM(Sales[Total])</f><v>25</v></c>
      <c r="B1"><f>SUM(Sales[[ Cost ]])</f><v>7.5</v></c>
      <c r="C1"><f>SUM(Sales[Qty])</f><v>7</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let table1_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
       xmlns:xr="http://schemas.microsoft.com/office/spreadsheetml/2014/revision"
       xmlns:xr3="http://schemas.microsoft.com/office/spreadsheetml/2016/revision3"
       id="1" xr:uid="{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}"
       name="Sales" displayName="Sales" ref="B2:E5" totalsRowCount="1">
  <autoFilter ref="B2:E4" xr:uid="{11111111-2222-3333-4444-555555555555}">
    <filterColumn colId="2"><filters><filter val="2.5"/></filters></filterColumn>
  </autoFilter>
  <sortState ref="B3:E4"><sortCondition ref="D3:D4"/></sortState>
  <tableColumns count="4">
    <tableColumn id="1" xr3:uid="{00000001-0000-0000-0000-000000000001}" name="Item" totalsRowLabel="Total"/>
    <tableColumn id="2" xr3:uid="{00000002-0000-0000-0000-000000000002}" name="Qty"/>
    <tableColumn id="3" xr3:uid="{00000003-0000-0000-0000-000000000003}" name=" Cost " dataDxfId="0"/>
    <tableColumn id="4" xr3:uid="{00000004-0000-0000-0000-000000000004}" name="Total" totalsRowFunction="sum">
      <calculatedColumnFormula>Sales[[#This Row],[Qty]]*Sales[[#This Row],[ Cost ]]</calculatedColumnFormula>
    </tableColumn>
  </tableColumns>
  <tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/>
  <extLst><ext uri="{12345678-1234-1234-1234-1234567890AB}"><customTag val="keep-me"/></ext></extLst>
</table>"#;

    let table1_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdMeta" Type="http://schemas.example.com/relationships/tableMeta" Target="meta.xml"/>
</Relationships>"#;

    let meta_xml = r#"<?xml version="1.0" encoding="UTF-8"?><meta keep="true"/>"#;

    build_zip(&[
        ("[Content_Types].xml", ct.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("docProps/core.xml", core_props.as_bytes()),
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1_xml.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet1_rels.as_bytes(),
        ),
        ("xl/worksheets/sheet2.xml", sheet2_xml.as_bytes()),
        ("xl/tables/table1.xml", table1_xml.as_bytes()),
        ("xl/tables/_rels/table1.xml.rels", table1_rels.as_bytes()),
        ("xl/tables/meta.xml", meta_xml.as_bytes()),
    ])
}

/// Rust port of `compare.py`'s OOXML package & table-integrity validator.
/// Verifies every ZIP entry, XML namespace binding, relationship, content type,
/// table ID/name uniqueness, column ID/name uniqueness, header-cell agreement,
/// `filterColumn colId` bounds, and structured-reference resolution.
fn assert_valid_ooxml_table_package(xlsx_bytes: &[u8]) {
    let mut archive = ZipArchive::new(Cursor::new(xlsx_bytes)).expect("valid ZIP");
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        assert!(
            seen_names.insert(name.clone()),
            "duplicate ZIP entry: {name}"
        );
        if entry.is_dir() {
            continue;
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).unwrap();
        parts.insert(name, buf);
    }

    // 1. Every XML / .rels part must parse with roxmltree (all namespaces bound!).
    for (name, bytes) in &parts {
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let text =
                std::str::from_utf8(bytes).unwrap_or_else(|e| panic!("{name}: invalid UTF-8: {e}"));
            roxmltree::Document::parse(text)
                .unwrap_or_else(|e| panic!("{name}: invalid XML: {e}\n{text}"));
        }
    }

    // 2. Parse `[Content_Types].xml` overrides.
    let ct_text = std::str::from_utf8(
        parts
            .get("[Content_Types].xml")
            .expect("missing [Content_Types].xml"),
    )
    .unwrap();
    let ct_doc = roxmltree::Document::parse(ct_text).unwrap();
    let mut ct_overrides: HashMap<String, String> = HashMap::new();
    for node in ct_doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Override")
    {
        if let (Some(pn), Some(ct)) = (node.attribute("PartName"), node.attribute("ContentType")) {
            ct_overrides.insert(pn.to_string(), ct.to_string());
        }
    }

    // 3. Re-parse through jadawel-core to check cell values and table invariants.
    let wb = parse_bytes(xlsx_bytes, Some("verify.xlsx"), &SecurityLimits::default())
        .expect("saved package must re-parse cleanly");

    let mut global_table_ids: HashSet<u32> = HashSet::new();
    let mut global_table_names: HashSet<String> = HashSet::new();
    let mut claimed_table_targets: HashSet<String> = HashSet::new();
    // Map lowercase table name/displayName -> set of lowercase column names.
    let mut table_cols_map: HashMap<String, HashSet<String>> = HashMap::new();
    let mut table_by_sheet_range: Vec<(usize, MergedRange, HashSet<String>)> = Vec::new();

    // The parts of the sheets in the order of the workbook.
    let sheet_paths: Vec<String> = {
        let xml = |path: &str| std::str::from_utf8(&parts[path]).unwrap();
        let book = roxmltree::Document::parse(xml("xl/workbook.xml")).unwrap();
        let links = roxmltree::Document::parse(xml("xl/_rels/workbook.xml.rels")).unwrap();
        let sheets = book
            .descendants()
            .filter(|n| n.tag_name().name() == "sheet");
        sheets
            .map(|sheet| {
                let id = sheet.attributes().find(|a| a.name() == "id").unwrap();
                let link = links
                    .descendants()
                    .find(|n| n.attribute("Id") == Some(id.value()))
                    .unwrap();
                let target = link.attribute("Target").unwrap();
                match target.strip_prefix('/') {
                    Some(path) => path.to_owned(),
                    None => format!("xl/{target}"),
                }
            })
            .collect()
    };
    for (s_idx, sheet_path) in sheet_paths.iter().enumerate() {
        let sheet_text = std::str::from_utf8(parts.get(sheet_path).unwrap()).unwrap();
        let sheet_doc = roxmltree::Document::parse(sheet_text).unwrap();
        let tp_rids: Vec<String> = sheet_doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "tablePart")
            .filter_map(|n| {
                n.attributes()
                    .find(|a| a.name() == "id")
                    .map(|a| a.value().to_string())
            })
            .collect();

        if tp_rids.is_empty() {
            continue;
        }
        let rels_path = sheet_path.replace("worksheets/", "worksheets/_rels/") + ".rels";
        let rels_text = std::str::from_utf8(
            parts
                .get(&rels_path)
                .unwrap_or_else(|| panic!("missing {rels_path}")),
        )
        .unwrap();
        let rels_doc = roxmltree::Document::parse(rels_text).unwrap();
        let mut rel_targets: HashMap<String, String> = HashMap::new();
        for rel in rels_doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Relationship")
        {
            if let (Some(id), Some(tgt)) = (rel.attribute("Id"), rel.attribute("Target")) {
                rel_targets.insert(id.to_string(), tgt.to_string());
            }
        }

        for rid in tp_rids {
            let tgt = rel_targets
                .get(&rid)
                .unwrap_or_else(|| panic!("{sheet_path}: missing rel {rid}"));
            let norm = if let Some(rest) = tgt.strip_prefix("../") {
                format!("xl/{rest}")
            } else {
                tgt.trim_start_matches('/').to_string()
            };
            assert!(
                claimed_table_targets.insert(norm.clone()),
                "table part {norm} referenced twice"
            );
            let ct_key = format!("/{norm}");
            assert_eq!(
                ct_overrides.get(&ct_key).map(String::as_str),
                Some("application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"),
                "missing table content-type override for {ct_key}"
            );
            let t_bytes = parts
                .get(&norm)
                .unwrap_or_else(|| panic!("missing table ZIP entry {norm}"));
            let t_text = std::str::from_utf8(t_bytes).unwrap();
            let t_doc = roxmltree::Document::parse(t_text).unwrap();
            let root = t_doc.root_element();
            assert_eq!(root.tag_name().name(), "table");

            let tid: u32 = root.attribute("id").unwrap().parse().unwrap();
            assert!(tid >= 1);
            assert!(global_table_ids.insert(tid), "duplicate table id {tid}");

            let tname = root.attribute("name").unwrap();
            let dname = root.attribute("displayName").unwrap();
            assert!(
                validate_table_name(tname).is_ok(),
                "invalid table name {tname:?}"
            );
            assert!(
                validate_table_name(dname).is_ok(),
                "invalid displayName {dname:?}"
            );
            assert!(
                global_table_names.insert(dname.to_lowercase()),
                "duplicate displayName {dname}"
            );
            if !tname.eq_ignore_ascii_case(dname) {
                assert!(
                    global_table_names.insert(tname.to_lowercase()),
                    "duplicate name {tname}"
                );
            }

            // Parse ref range.
            let ref_str = root.attribute("ref").unwrap();
            let (a_s, b_s) = ref_str.split_once(':').unwrap();
            let (r1, c1) = jadawel_core::model::parse_cell_ref(a_s).unwrap();
            let (r2, c2) = jadawel_core::model::parse_cell_ref(b_s).unwrap();
            let rng = MergedRange::clamped(r1, c1, r2, c2);
            let width = (rng.end_col - rng.start_col + 1) as usize;
            let has_header = root.attribute("headerRowCount").unwrap_or("1") != "0";

            // Check tableColumns.
            let cols_node = root
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "tableColumns")
                .unwrap();
            let declared_count: usize = cols_node.attribute("count").unwrap().parse().unwrap();
            let col_nodes: Vec<_> = cols_node
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "tableColumn")
                .collect();
            assert_eq!(declared_count, width);
            assert_eq!(col_nodes.len(), width);

            let mut col_ids = HashSet::new();
            let mut col_names_lower = HashSet::new();
            for (ci, cn) in col_nodes.iter().enumerate() {
                let cid: u32 = cn.attribute("id").unwrap().parse().unwrap();
                assert!(cid >= 1 && col_ids.insert(cid), "duplicate col id {cid}");
                let cname = cn.attribute("name").unwrap();
                assert!(!cname.trim().is_empty(), "empty column name");
                assert!(
                    col_names_lower.insert(cname.to_lowercase()),
                    "duplicate col name {cname:?}"
                );
                if has_header {
                    let hc = wb.sheets[s_idx]
                        .get_cell(rng.start_row, rng.start_col + ci as u32)
                        .expect("header cell must exist");
                    assert_eq!(
                        hc.value,
                        CellValue::text(cname),
                        "header cell must exactly equal tableColumn name {cname:?}"
                    );
                }
                // Check dxf ids within bounds.
                for attr in ["headerRowDxfId", "dataDxfId", "totalsRowDxfId"] {
                    if let Some(v) = cn.attribute(attr) {
                        let d: usize = v.parse().unwrap();
                        assert!(
                            d < wb.dxf_styles.len(),
                            "out-of-range {attr}={d} (dxf count={})",
                            wb.dxf_styles.len()
                        );
                    }
                }
            }
            for attr in [
                "headerRowDxfId",
                "dataDxfId",
                "totalsRowDxfId",
                "tableBorderDxfId",
                "headerRowBorderDxfId",
                "totalsRowBorderDxfId",
            ] {
                if let Some(v) = root.attribute(attr) {
                    let d: usize = v.parse().unwrap();
                    assert!(
                        d < wb.dxf_styles.len(),
                        "out-of-range table {attr}={d} (dxf count={})",
                        wb.dxf_styles.len()
                    );
                }
            }

            // Check every `<filterColumn colId>` is in `0..width`.
            for fc in root
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "filterColumn")
            {
                let col_id: usize = fc.attribute("colId").unwrap().parse().unwrap();
                assert!(
                    col_id < width,
                    "filterColumn colId={col_id} out of range for table width {width}"
                );
            }

            table_cols_map.insert(dname.to_lowercase(), col_names_lower.clone());
            table_cols_map.insert(tname.to_lowercase(), col_names_lower.clone());
            table_by_sheet_range.push((s_idx, rng, col_names_lower));
        }
    }

    let actual_table_files: HashSet<String> = parts
        .keys()
        .filter(|k| {
            k.strip_prefix("xl/tables/table")
                .and_then(|r| r.strip_suffix(".xml"))
                .is_some_and(|digits| {
                    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
                })
        })
        .cloned()
        .collect();
    assert_eq!(
        claimed_table_targets, actual_table_files,
        "orphan or unclaimed xl/tables/table*.xml parts"
    );

    // 4. Verify structured references in all formulas & defined names resolve to existing tables/columns!
    let check_formula_refs = |formula: &str,
                              owner_cols: Option<&HashSet<String>>,
                              context: &str| {
        let bytes = formula.as_bytes();
        let mut i = 0usize;
        let mut in_str = false;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                in_str = !in_str;
                i += 1;
                continue;
            }
            if in_str {
                i += 1;
                continue;
            }
            if bytes[i] == b'[' {
                // Find matching balanced `]` respecting `'` escapes.
                let mut depth = 0usize;
                let mut j = i;
                while j < bytes.len() {
                    if bytes[j] == b'\'' && j + 1 < bytes.len() {
                        let next_ch = formula[j + 1..].chars().next().unwrap();
                        j += 1 + next_ch.len_utf8();
                        continue;
                    }
                    if bytes[j] == b'[' {
                        depth += 1;
                    } else if bytes[j] == b']' {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    let ch = formula[j..].chars().next().unwrap();
                    j += ch.len_utf8();
                }
                // Look backwards for optional table identifier.
                let prefix_start = {
                    let mut k = i;
                    while k > 0 {
                        let prev = formula[..k].chars().next_back().unwrap();
                        if prev == '_' || prev == '.' || prev == '\\' || prev.is_alphanumeric() {
                            k -= prev.len_utf8();
                        } else {
                            break;
                        }
                    }
                    k
                };
                let tbl_ident = &formula[prefix_start..i];
                let cols_set = if !tbl_ident.is_empty() {
                    let Some(set) = table_cols_map.get(&tbl_ident.to_lowercase()) else {
                        panic!(
                            "{context}: unresolved table name {tbl_ident:?} in formula {formula:?}"
                        );
                    };
                    Some(set)
                } else {
                    owner_cols
                };
                if let Some(valid_cols) = cols_set {
                    let bracket_part = &formula[i..j];
                    if let Some(items) = parse_sref_items(bracket_part) {
                        for item in items {
                            if let SrefItem::Column(tok) = item {
                                if !tok.is_empty() {
                                    assert!(
                                        valid_cols.contains(&tok.to_lowercase()),
                                        "{context}: unresolved column {tok:?} in {formula:?} (valid={valid_cols:?})"
                                    );
                                }
                            }
                        }
                    }
                }
                i = j;
                continue;
            }
            let ch = formula[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    };

    for (name, expr) in &wb.defined_names {
        check_formula_refs(expr, None, &format!("definedName {name}"));
    }
    for (s_idx, sheet) in wb.sheets.iter().enumerate() {
        for (name, expr) in sheet.local_names() {
            check_formula_refs(expr, None, &format!("sheet {s_idx} localName {name}"));
        }
        for (&(r, c), cell) in &sheet.cells {
            if let Some(ref f) = cell.formula {
                let owner = table_by_sheet_range
                    .iter()
                    .find(|(si, rng, _)| *si == s_idx && rng.contains(r, c))
                    .map(|(_, _, cols)| cols);
                check_formula_refs(f, owner, &format!("sheet {s_idx} cell ({r},{c})"));
            }
        }
        for tbl in &sheet.tables {
            let owner = table_cols_map.get(&tbl.display_name.to_lowercase());
            for col in &tbl.columns {
                if let Some(ref f) = col.calculated_column_formula {
                    check_formula_refs(
                        f,
                        owner,
                        &format!("table {} calc col {}", tbl.name, col.name),
                    );
                }
                if let Some(ref f) = col.totals_row_formula {
                    check_formula_refs(
                        f,
                        owner,
                        &format!("table {} totals col {}", tbl.name, col.name),
                    );
                }
            }
        }
    }
}

#[test]
fn finding_1_multibyte_utf8_names_never_panic() {
    let theme = jadawel_core::model::default_theme_colors();
    // Exact reproduction from review (`table.rs:1193` panic on `"سسسسسسسس"`).
    assert!(resolve_builtin_excel_table_style("سسسسسسسس", &theme).is_none());
    assert!(resolve_builtin_excel_table_style("TableStyleسسس", &theme).is_none());
    assert!(resolve_builtin_excel_table_style("جدول_البيانات_٢٠٢٦", &theme).is_none());
    assert!(resolve_builtin_excel_table_style("🚀TableStyleLight1", &theme).is_none());
    assert!(validate_table_name("سسسسسسسس").is_ok());
    let rewritten = rewrite_structured_refs_in_formula(
        "SUM(سسسسسسسس[الكمية])+1",
        &StructuredRefRewrite::RenameTable {
            old_table: "سسسسسسسس",
            new_table: "جدول_جديد",
        },
    );
    assert_eq!(rewritten, "SUM(جدول_جديد[الكمية])+1");
}

#[test]
fn design_rule_untouched_table_is_byte_for_byte_identical_with_rels_and_extlst() {
    let orig_bytes = build_rich_excel_table_xlsx();
    let orig_parts = read_zip_parts(&orig_bytes);

    let wb = parse_bytes(&orig_bytes, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].tables.len(), 1);
    assert!(!wb.sheets[0].tables[0].dirty);

    let saved_bytes = write_xlsx(&wb).unwrap();
    let saved_parts = read_zip_parts(&saved_bytes);

    // Byte-for-byte preservation of table XML, table rels, and related meta.xml!
    assert_eq!(
        orig_parts["xl/tables/table1.xml"],
        saved_parts["xl/tables/table1.xml"]
    );
    assert_eq!(
        orig_parts["xl/tables/_rels/table1.xml.rels"],
        saved_parts["xl/tables/_rels/table1.xml.rels"]
    );
    assert_eq!(
        orig_parts["xl/tables/meta.xml"],
        saved_parts["xl/tables/meta.xml"]
    );

    // Finding 10: `[Content_Types].xml` preserves BOTH docProps/core.xml AND tables AND meta.xml!
    let ct = std::str::from_utf8(&saved_parts["[Content_Types].xml"]).unwrap();
    assert!(ct.contains("/docProps/core.xml"));
    assert!(ct.contains("/xl/tables/table1.xml"));
    assert!(ct.contains("/xl/tables/meta.xml"));

    assert_valid_ooxml_table_package(&saved_bytes);
}

#[test]
fn finding_2_and_3_renames_duplicate_headers_spaces_and_single_undo_step() {
    let orig_bytes = build_rich_excel_table_xlsx();
    let wb = parse_bytes(&orig_bytes, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();

    // Finding 3: `" Cost "` header keeps exact leading/trailing spaces without trimming!
    assert_eq!(wb.sheets[0].tables[0].columns[2].name, " Cost ");
    assert_eq!(
        wb.sheets[0].get_cell(1, 3).unwrap().value,
        CellValue::text(" Cost ")
    );

    let mut s = EditSession::from_workbook(wb);

    // 1. Rename header `" Cost "` -> `" Unit Cost "` (with spaces preserved!).
    s.set_cell_input(0, 1, 3, " Unit Cost ").unwrap();
    assert_eq!(
        s.workbook().sheets[0].tables[0].columns[2].name,
        " Unit Cost "
    );
    assert_eq!(
        s.workbook().sheets[0].get_cell(1, 3).unwrap().value,
        CellValue::text(" Unit Cost ")
    );
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(2, 4)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Qty]*[@[ Unit Cost ]]")
    );
    assert_eq!(
        s.workbook().sheets[0].tables[0].columns[3]
            .calculated_column_formula
            .as_deref(),
        Some("Sales[[#This Row],[Qty]]*Sales[[#This Row],[ Unit Cost ]]")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[ Unit Cost ]])")
    );

    // Single undo step restores BOTH header cell AND all rewritten structured refs!
    assert!(s.undo());
    assert_eq!(s.workbook().sheets[0].tables[0].columns[2].name, " Cost ");
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[ Cost ]])")
    );
    assert!(s.redo());

    // 2. Typing a duplicate header `"Qty"` into col 2 auto-suffixes to `"Qty2"` and rewrites refs!
    s.set_cell_input(0, 1, 3, "Qty").unwrap();
    assert_eq!(s.workbook().sheets[0].tables[0].columns[2].name, "Qty2");
    assert_eq!(
        s.workbook().sheets[0].get_cell(1, 3).unwrap().value,
        CellValue::text("Qty2")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Qty2])")
    );

    // 3. Renaming the table rewrites formulas on every sheet, calculated columns, definedName, localName!
    let tid = s.workbook().sheets[0].tables[0].id;
    s.rename_table(0, tid, "Revenue_2026").unwrap();
    assert_eq!(
        s.workbook()
            .defined_names
            .get("GrandTotal")
            .map(String::as_str),
        Some("SUM(Revenue_2026[Total])")
    );
    assert_eq!(
        s.workbook().sheets[0]
            .local_names()
            .get("LocalQty")
            .map(String::as_str),
        Some("SUM(Revenue_2026[Qty])")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Revenue_2026[Total])")
    );
    assert_eq!(
        s.workbook().sheets[0].tables[0].columns[3]
            .calculated_column_formula
            .as_deref(),
        Some("Revenue_2026[[#This Row],[Qty]]*Revenue_2026[[#This Row],[Qty2]]")
    );

    let saved = write_xlsx(s.workbook()).unwrap();
    // Surgical patch preserved `<extLst>`, `xr:uid`, `sortState`, and `table1.xml.rels`!
    let saved_parts = read_zip_parts(&saved);
    let t1_xml = std::str::from_utf8(&saved_parts["xl/tables/table1.xml"]).unwrap();
    assert!(
        t1_xml.contains("keep-me"),
        "extLst preserved after edit: {t1_xml}"
    );
    assert!(
        t1_xml.contains("xr:uid="),
        "xr:uid preserved after edit: {t1_xml}"
    );
    assert!(
        t1_xml.contains("<sortState"),
        "sortState preserved after edit: {t1_xml}"
    );
    assert!(saved_parts.contains_key("xl/tables/_rels/table1.xml.rels"));
    assert_valid_ooxml_table_package(&saved);

    // 4. `clear_range` on a header cell also rewrites structured refs in one undo step!
    let mut s_hdr = EditSession::from_workbook(
        parse_bytes(&orig_bytes, Some("rich.xlsx"), &SecurityLimits::default()).unwrap(),
    );
    s_hdr.clear_range(0, 1, 3, 1, 3).unwrap();
    assert_eq!(
        s_hdr.workbook().sheets[0].tables[0].columns[2].name,
        "Column1"
    );
    assert_eq!(
        s_hdr.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Column1])")
    );
    assert!(s_hdr.undo());
    assert_eq!(
        s_hdr.workbook().sheets[0].tables[0].columns[2].name,
        " Cost "
    );
    assert_eq!(
        s_hdr.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[ Cost ]])")
    );
}

#[test]
fn finding_4_col_insert_delete_remaps_filter_sort_and_deleted_refs_become_ref_error() {
    let orig_bytes = build_rich_excel_table_xlsx();
    let wb = parse_bytes(&orig_bytes, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();
    let mut s = EditSession::from_workbook(wb);

    // Table is B2:E5 (cols 1..=4). Filter is on colId="2" (col D, `" Cost "`), sortCondition ref="D3:D4".
    // Insert a column at col 2 (C, between Item and Qty): filter colId 2 -> 3, sort D3:D4 -> E3:E4!
    s.insert_cols(0, 2, 1).unwrap();
    let saved_ci = write_xlsx(s.workbook()).unwrap();
    let ci_parts = read_zip_parts(&saved_ci);
    let ci_xml = std::str::from_utf8(&ci_parts["xl/tables/table1.xml"]).unwrap();
    assert!(
        ci_xml.contains("colId=\"3\""),
        "filter colId shifted 2->3: {ci_xml}"
    );
    assert!(
        ci_xml.contains("ref=\"B3:F4\""),
        "sortState ref expanded: {ci_xml}"
    );
    assert!(
        ci_xml.contains("ref=\"E3:E4\""),
        "sortCondition ref shifted: {ci_xml}"
    );
    assert_valid_ooxml_table_package(&saved_ci);

    // Now delete col 4 (E, `" Cost "`, which has BOTH the filter and the sortCondition and is referenced!).
    s.delete_cols(0, 4, 1).unwrap();
    // References to deleted column `" Cost "` become `#REF!`!
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(#REF!)")
    );
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(2, 4)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Qty]*#REF!")
    );
    let saved_cd = write_xlsx(s.workbook()).unwrap();
    let cd_parts = read_zip_parts(&saved_cd);
    let cd_xml = std::str::from_utf8(&cd_parts["xl/tables/table1.xml"]).unwrap();
    // Filtered column was deleted -> `<filterColumn>` removed!
    assert!(
        !cd_xml.contains("filterColumn"),
        "deleted column filter removed: {cd_xml}"
    );
    // Sorted column was deleted -> empty `<sortState>` removed!
    assert!(
        !cd_xml.contains("<sortState"),
        "empty sortState removed: {cd_xml}"
    );
    assert_valid_ooxml_table_package(&saved_cd);
}

#[test]
fn finding_5_delete_sheet_rewrites_to_ref_and_copy_sheet_renames_table_and_formulas() {
    let orig_bytes = build_rich_excel_table_xlsx();
    let wb = parse_bytes(&orig_bytes, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();

    // 1. `copy_sheet`: copies table `Sales` -> `Sales2`, strips xr:uid on copy, rewrites copied formulas!
    let mut s_copy = EditSession::from_workbook(wb.clone());
    let new_idx = s_copy.copy_sheet(0, Some("DataCopy")).unwrap();
    assert_eq!(new_idx, 2);
    assert_eq!(s_copy.workbook().sheets[2].tables[0].display_name, "Sales2");
    assert_eq!(
        s_copy.workbook().sheets[2]
            .local_names()
            .get("LocalQty")
            .map(String::as_str),
        Some("SUM(Sales2[Qty])")
    );
    assert_eq!(
        s_copy.workbook().sheets[2].tables[0].columns[3]
            .calculated_column_formula
            .as_deref(),
        Some("Sales2[[#This Row],[Qty]]*Sales2[[#This Row],[ Cost ]]")
    );
    // Original sheet 1 and Summary still point to `Sales`!
    assert_eq!(
        s_copy.workbook().sheets[1]
            .get_cell(0, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Total])")
    );
    let copy_saved = write_xlsx(s_copy.workbook()).unwrap();
    assert_valid_ooxml_table_package(&copy_saved);

    // 2. Direct model clone (`wb.sheets.push(dup)`) also renames table & formulas cleanly on write!
    let mut wb_direct = wb.clone();
    let mut dup = wb_direct.sheets[0].clone();
    dup.name = "Data (2)".to_string();
    wb_direct.sheets.push(dup);
    let direct_saved = write_xlsx(&wb_direct).unwrap();
    let direct_reopened =
        parse_bytes(&direct_saved, Some("copy.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(direct_reopened.sheets[2].tables[0].display_name, "Sales2");
    assert_eq!(
        direct_reopened.sheets[2]
            .local_names()
            .get("LocalQty")
            .map(String::as_str),
        Some("SUM(Sales2[Qty])")
    );
    assert_valid_ooxml_table_package(&direct_saved);

    // 3. `delete_sheet`: deleting sheet 0 (`Data`) turns outside refs to `Sales` into `#REF!`!
    let mut s_del = EditSession::from_workbook(wb);
    s_del.delete_sheet(0).unwrap();
    assert_eq!(
        s_del.workbook().sheets[0]
            .get_cell(0, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(#REF!)")
    );
    assert_eq!(
        s_del
            .workbook()
            .defined_names
            .get("GrandTotal")
            .map(String::as_str),
        Some("SUM(#REF!)")
    );
    let del_saved = write_xlsx(s_del.workbook()).unwrap();
    assert_valid_ooxml_table_package(&del_saved);
}

#[test]
fn finding_6_invalid_dxf_id_drops_only_that_attribute() {
    let orig = build_rich_excel_table_xlsx();
    let mut parts = read_zip_parts(&orig);
    let t1 = std::str::from_utf8(&parts["xl/tables/table1.xml"]).unwrap();
    let bad = t1.replace("name=\"Qty\"", "name=\"Qty\" dataDxfId=\"9999\"");
    parts.insert("xl/tables/table1.xml".into(), bad.into_bytes());
    let entries: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let bad_zip = build_zip(&entries);

    let wb = parse_bytes(&bad_zip, Some("badid.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].tables[0].columns[1].data_dxf_id, None);
    assert_eq!(wb.sheets[0].tables[0].columns[2].data_dxf_id, Some(0)); // valid dxfId kept!

    let saved = write_xlsx(&wb).unwrap();
    let saved_parts = read_zip_parts(&saved);
    let t1_out = std::str::from_utf8(&saved_parts["xl/tables/table1.xml"]).unwrap();
    assert!(!t1_out.contains("9999"), "invalid dxfId dropped: {t1_out}");
    assert!(
        t1_out.contains("dataDxfId=\"0\""),
        "valid dxfId kept: {t1_out}"
    );
    assert!(t1_out.contains("keep-me"), "extLst kept: {t1_out}");
    assert!(t1_out.contains("xr:uid="), "xr:uid kept: {t1_out}");
    assert_valid_ooxml_table_package(&saved);
}

#[test]
fn finding_7_unreadable_and_overlapping_tables_preserved_verbatim_and_warn_on_collision() {
    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>H1</t></is></c></row></sheetData>
  <tableParts count="2"><tablePart r:id="rId1"/><tablePart r:id="rId2"/></tableParts>
</worksheet>"#;
    let sheet_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table2.xml"/>
</Relationships>"#;
    let valid_t1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Orders1" displayName="Orders1" ref="A1:A2">
  <tableColumns count="1"><tableColumn id="1" name="H1"/></tableColumns>
</table>"#;
    let overlapping_t2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="2" name="Orders2" displayName="Orders2" ref="A1:B3">
  <tableColumns count="2"><tableColumn id="1" name="H1"/><tableColumn id="2" name="H2"/></tableColumns>
</table>"#;

    let zip_bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
        ("xl/tables/table1.xml", valid_t1.as_bytes()),
        ("xl/tables/table2.xml", overlapping_t2.as_bytes()),
    ]);
    let wb = parse_bytes(&zip_bytes, Some("overlap.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].tables.len(), 1);
    assert_eq!(wb.sheets[0].opaque_tables.len(), 1);

    // Saving untouched preserves BOTH table parts byte-for-byte!
    let saved = write_xlsx(&wb).unwrap();
    let saved_parts = read_zip_parts(&saved);
    assert_eq!(saved_parts["xl/tables/table1.xml"], valid_t1.as_bytes());
    assert_eq!(
        saved_parts["xl/tables/table2.xml"],
        overlapping_t2.as_bytes()
    );

    // Colliding structural edits REFUSE before mutating anything, naming the opaque table,
    // so nothing is ever silently dropped!
    let mut s = EditSession::from_workbook(wb);
    let err = s
        .delete_rows(0, 0, 1)
        .expect_err("colliding delete_rows must refuse");
    let msg = err.to_string();
    assert!(
        msg.contains(OPAQUE_TABLE_COLLISION_PREFIX) && msg.contains("Orders2"),
        "expected refusal naming Orders2, got: {msg}"
    );
    assert_eq!(s.workbook().sheets[0].opaque_tables.len(), 1);
    // Inserting a row through the opaque table is also refused cleanly.
    let err_ins = s
        .insert_rows(0, 1, 1)
        .expect_err("colliding insert_rows must refuse");
    assert!(err_ins.to_string().contains("Orders2"));
    // Leave a visible sheet so the last-sheet guard cannot mask the table refusal.
    s.add_sheet("Spare", false).unwrap();
    let err_del_sheet = s
        .delete_sheet(0)
        .expect_err("deleting sheet with opaque table must refuse");
    assert!(err_del_sheet.to_string().contains("Orders2"));
    // A copy would not have the table.
    for err in [
        s.duplicate_sheet(0).expect_err("copying must refuse"),
        s.copy_sheet(0, None).expect_err("copying must refuse"),
    ] {
        assert!(err.to_string().contains("Orders2"));
    }
    assert_eq!(s.workbook().sheets.len(), 2);
    // Non-colliding cell edits still succeed and keep the opaque table verbatim!
    s.set_cell_input(0, 5, 5, "ok").unwrap();
    assert_eq!(s.workbook().sheets[0].opaque_tables.len(), 1);
    let saved_after_cell = write_xlsx(s.workbook()).unwrap();
    let parts_after_cell = read_zip_parts(&saved_after_cell);
    assert_eq!(
        parts_after_cell["xl/tables/table2.xml"],
        overlapping_t2.as_bytes()
    );
    // Must remain editable (did not pollute `truncation_warnings`).
    assert!(s.workbook().truncation_warnings.is_empty());
}

#[test]
fn finding_8_and_9_table_style_cache_equivalence_and_cell_numfmt_precedence() {
    let orig = build_rich_excel_table_xlsx();
    let wb = parse_bytes(&orig, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];

    // Finding 9: column 2 (`" Cost "`) has `dataDxfId="0"` whose DXF has `formatCode="$#,##0.00"` + bold.
    // Display must keep the cell's own number format (`num_fmt_id == 0`, General -> `"2.5"`),
    // while still applying the DXF's bold font!
    let d3_style = effective_cell_style(&wb, sheet, 2, 3);
    assert_eq!(d3_style.num_fmt_id, 0);
    assert_eq!(d3_style.num_fmt_code, None);
    assert!(d3_style.font.bold);
    assert_eq!(sheet.formatted_cell_text(2, 3, &wb), "2.5");

    // Finding 8: `TableStyleCache` produces identical styles to `effective_cell_style` across
    // 1-col, 2-col, and 4-col tables with banded rows & cols, first/last col, header & total rows!
    let mut s = EditSession::new_blank(false);
    for r in 0..6 {
        for c in 0..8 {
            s.set_cell_input(0, r, c, &format!("v{r}_{c}")).unwrap();
        }
    }
    // 1-col table, 2-col table, 4-col table
    s.create_table(
        0,
        0,
        0,
        4,
        0,
        TableCreateOptions {
            banded_rows: true,
            banded_columns: true,
            first_column: true,
            last_column: true,
            total_row: true,
            style_id: Some("TableStyleMedium2".into()),
            ..Default::default()
        },
    )
    .unwrap();
    s.create_table(
        0,
        0,
        1,
        5,
        2,
        TableCreateOptions {
            banded_rows: true,
            banded_columns: true,
            first_column: true,
            last_column: true,
            total_row: true,
            style_id: Some("TableStyleDark3".into()),
            ..Default::default()
        },
    )
    .unwrap();
    s.create_table(
        0,
        0,
        4,
        5,
        7,
        TableCreateOptions {
            banded_rows: true,
            banded_columns: true,
            first_column: true,
            last_column: true,
            total_row: false,
            style_id: Some("TableStyleLight15".into()),
            ..Default::default()
        },
    )
    .unwrap();

    let wb2 = s.workbook();
    let sh2 = &wb2.sheets[0];
    let caches: Vec<TableStyleCache<'_>> = sh2
        .tables
        .iter()
        .map(|t| TableStyleCache::new(wb2, t))
        .collect();
    for r in 0..6 {
        for c in 0..8 {
            let expected = effective_cell_style(wb2, sh2, r, c);
            if let Some(tc) = caches.iter().find(|tc| tc.table.range.contains(r, c)) {
                let sid = sh2.get_cell(r, c).map_or(0, |cell| cell.style_id);
                let cached = tc.resolve_cell(wb2, sh2, r, c, sid);
                assert_eq!(cached.as_ref(), &expected, "mismatch at ({r},{c})");
            }
        }
    }
}

#[test]
fn prefixed_namespace_table_survives_untouched_and_edited() {
    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Alpha</t></is></c><c r="B1" t="inlineStr"><is><t>Beta</t></is></c></row>
    <row r="2"><c r="A2"><v>1</v></c><c r="B2"><v>2</v></c></row>
  </sheetData>
  <tableParts count="1"><tablePart r:id="rId1"/></tableParts>
</worksheet>"#;
    let sheet_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/>
</Relationships>"#;
    let prefixed_tbl = r#"<?xml version="1.0" encoding="UTF-8"?>
<x:table xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Prefixed" displayName="Prefixed" ref="A1:B2">
  <x:autoFilter ref="A1:B2"><x:filterColumn colId="1"><x:filters><x:filter val="2"/></x:filters></x:filterColumn></x:autoFilter>
  <x:tableColumns count="2"><x:tableColumn id="1" name="Alpha"/><x:tableColumn id="2" name="Beta"/></x:tableColumns>
  <x:tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/>
</x:table>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
        ("xl/tables/table1.xml", prefixed_tbl.as_bytes()),
    ]);
    let wb = parse_bytes(&bytes, Some("prefixed.xlsx"), &SecurityLimits::default()).unwrap();

    // Untouched save: byte-for-byte identical.
    let untouched = write_xlsx(&wb).unwrap();
    assert_eq!(
        read_zip_parts(&untouched)["xl/tables/table1.xml"],
        prefixed_tbl.as_bytes()
    );
    assert_valid_ooxml_table_package(&untouched);

    // Edited save (insert column inside table): keeps `xmlns:x`, shifts `x:filterColumn colId` 1->2!
    let mut s = EditSession::from_workbook(wb);
    s.insert_cols(0, 1, 1).unwrap();
    let edited = write_xlsx(s.workbook()).unwrap();
    let edited_t1 = std::str::from_utf8(&read_zip_parts(&edited)["xl/tables/table1.xml"])
        .unwrap()
        .to_string();
    assert!(edited_t1.contains("xmlns:x="), "{edited_t1}");
    assert!(edited_t1.contains("colId=\"2\""), "{edited_t1}");
    assert!(edited_t1.contains("<x:tableColumns"), "{edited_t1}");
    assert_valid_ooxml_table_package(&edited);
}

#[test]
fn random_edit_property_test_300_seeds() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn usize(&mut self, bound: usize) -> usize {
            (self.next() as usize) % bound
        }
    }

    let base_bytes = build_rich_excel_table_xlsx();
    let base_wb = parse_bytes(&base_bytes, Some("seed.xlsx"), &SecurityLimits::default()).unwrap();

    let header_pool = [
        "Price",
        " Cost ",
        "Qty",
        "Total",
        "  Spaced  ",
        "السعر",
        "Unit [USD]",
        "Tax#1",
        "O'Brien",
        "Item",
        "",
    ];
    let table_names = [
        "Sales",
        "Orders_2026",
        "جدول_المبيعات",
        "Rev.Q1",
        "Alpha_Beta",
    ];

    for seed in 1u64..=300 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A_F0F0_0F0F);
        let mut s = EditSession::from_workbook(base_wb.clone());
        let steps = 8 + rng.usize(10);

        for _ in 0..steps {
            let n_sheets = s.workbook().sheets.len();
            if n_sheets == 0 {
                break;
            }
            let s_idx = rng.usize(n_sheets);
            let op = rng.usize(12);
            match op {
                0 => {
                    // Rename table
                    if let Some(tbl) = s.workbook().sheets[s_idx].tables.first() {
                        let tid = tbl.id;
                        let cand = format!(
                            "{}_{}",
                            table_names[rng.usize(table_names.len())],
                            rng.usize(99)
                        );
                        let _ = s.rename_table(s_idx, tid, &cand);
                    }
                }
                1 | 2 => {
                    // Edit a header cell (new name, duplicate name, spaces, Arabic, special chars, or blank)
                    if let Some(tbl) = s.workbook().sheets[s_idx].tables.first() {
                        if tbl.header_row {
                            let hr = tbl.range.start_row;
                            let width = (tbl.range.end_col - tbl.range.start_col + 1) as usize;
                            let hc = tbl.range.start_col + rng.usize(width) as u32;
                            let txt = header_pool[rng.usize(header_pool.len())];
                            let _ = s.set_cell_input(s_idx, hr, hc, txt);
                        }
                    }
                }
                3 => {
                    // Insert 1..=2 rows above or inside table
                    let at = rng.usize(7) as u32;
                    let cnt = 1 + rng.usize(2) as u32;
                    let _ = s.insert_rows(s_idx, at, cnt);
                }
                4 => {
                    // Delete 1 row above or inside table
                    let at = rng.usize(7) as u32;
                    let _ = s.delete_rows(s_idx, at, 1);
                }
                5 => {
                    // Insert 1..=2 cols before or inside table
                    let at = rng.usize(6) as u32;
                    let cnt = 1 + rng.usize(2) as u32;
                    let _ = s.insert_cols(s_idx, at, cnt);
                }
                6 => {
                    // Delete 1 col before or inside table
                    let at = rng.usize(6) as u32;
                    let _ = s.delete_cols(s_idx, at, 1);
                }
                7 => {
                    // Type directly below a table (to test auto-extend when total_row is off)
                    if let Some(tbl) = s.workbook().sheets[s_idx].tables.first() {
                        let r = tbl.range.end_row.saturating_add(1);
                        let c = tbl.range.start_col;
                        let _ = s.set_cell_input(s_idx, r, c, "NewRow");
                    }
                }
                8 => {
                    // Toggle table options (total_row, banded_rows, banded_columns, first/last col)
                    if let Some(tbl) = s.workbook().sheets[s_idx].tables.first() {
                        let tid = tbl.id;
                        let patch = TableOptionsPatch {
                            total_row: Some(rng.usize(2) == 0),
                            banded_rows: Some(rng.usize(2) == 0),
                            banded_columns: Some(rng.usize(2) == 0),
                            first_column: Some(rng.usize(2) == 0),
                            last_column: Some(rng.usize(2) == 0),
                            ..Default::default()
                        };
                        let _ = s.update_table_options(s_idx, tid, &patch);
                    }
                }
                9 => {
                    // Copy a sheet (cap at 5 sheets so seeds stay fast)
                    if n_sheets < 5 {
                        let _ = s.copy_sheet(s_idx, None);
                    }
                }
                10 => {
                    // Delete a sheet (when > 1 sheet)
                    if n_sheets > 1 {
                        let _ = s.delete_sheet(s_idx);
                    }
                }
                _ => {
                    // Undo / redo
                    if rng.usize(2) == 0 {
                        let _ = s.undo();
                    } else {
                        let _ = s.redo();
                    }
                }
            }
        }

        let saved = write_xlsx(s.workbook())
            .unwrap_or_else(|e| panic!("seed {seed}: write_xlsx failed: {e}"));
        assert_valid_ooxml_table_package(&saved);
    }
}

#[test]
fn rereview_1_hash_named_column_never_confused_with_special_selector() {
    let orig = build_rich_excel_table_xlsx();
    let wb = parse_bytes(&orig, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();

    // 1. Typing `#Data` as a header, then renaming to `Price`, must rewrite BOTH
    //    escaped `'#Data` references AND keep real `#Data` / `#This Row` / `#Totals` intact!
    let mut s = EditSession::from_workbook(wb.clone());
    s.set_cell_input(1, 2, 0, "=SUM(Sales[[#Data],[ Cost ]])")
        .unwrap();
    s.set_cell_input(1, 2, 1, "=SUM(Sales[[#Totals],[Total]])")
        .unwrap();
    let before = write_xlsx(s.workbook()).unwrap();

    s.set_cell_input(0, 1, 3, "#Data").unwrap();
    assert_eq!(s.workbook().sheets[0].tables[0].columns[2].name, "#Data");
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[['#Data]])")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(2, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[#Data],['#Data]])")
    );
    let saved_hash = write_xlsx(s.workbook()).unwrap();
    assert_valid_ooxml_table_package(&saved_hash);

    // Rename `#Data` -> `Price`: real `#Data` selector MUST remain `#Data`, while `'#Data` -> `Price`!
    s.set_cell_input(0, 1, 3, "Price").unwrap();
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Price])")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(2, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[#Data],[Price]])")
    );
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(2, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[#Totals],[Total]])")
    );
    assert_eq!(
        s.workbook().sheets[0].tables[0].columns[3]
            .calculated_column_formula
            .as_deref(),
        Some("Sales[[#This Row],[Qty]]*Sales[[#This Row],[Price]]")
    );
    let saved_price = write_xlsx(s.workbook()).unwrap();
    assert_valid_ooxml_table_package(&saved_price);

    // Undo twice restores exact bytes.
    assert!(s.undo());
    assert!(s.undo());
    assert_eq!(write_xlsx(s.workbook()).unwrap(), before);
    assert!(s.redo());
    assert!(s.redo());
    assert_eq!(write_xlsx(s.workbook()).unwrap(), saved_price);

    // 2. Typing `#Data` as a header, then deleting that column -> `#REF!`, while `#Totals` stays!
    let mut s_del = EditSession::from_workbook(wb.clone());
    s_del
        .set_cell_input(1, 2, 0, "=SUM(Sales[[#Data],[Qty]])")
        .unwrap();
    s_del.set_cell_input(0, 1, 3, "#Data").unwrap();
    s_del.delete_cols(0, 3, 1).unwrap();
    assert_eq!(
        s_del.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(#REF!)")
    );
    // Formula using real `#Data` selector on surviving `Qty` column MUST NOT become `#REF!`!
    assert_eq!(
        s_del.workbook().sheets[1]
            .get_cell(2, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[[#Data],[Qty]])")
    );
    assert_valid_ooxml_table_package(&write_xlsx(s_del.workbook()).unwrap());

    // 3. Native Excel single-bracket form `SUM(Sales['#Data])` parsed directly from file!
    let mut parts = read_zip_parts(&orig);
    let t1 = std::str::from_utf8(&parts["xl/tables/table1.xml"])
        .unwrap()
        .replace("name=\" Cost \"", "name=\"#Data\"")
        .replace("[ Cost ]", "['#Data]");
    let sh1 = std::str::from_utf8(&parts["xl/worksheets/sheet1.xml"])
        .unwrap()
        .replace("<t> Cost </t>", "<t>#Data</t>")
        .replace("[@[ Cost ]]", "[@'#Data]");
    let sh2 = std::str::from_utf8(&parts["xl/worksheets/sheet2.xml"])
        .unwrap()
        .replace("SUM(Sales[[ Cost ]])", "SUM(Sales['#Data])");
    parts.insert("xl/tables/table1.xml".into(), t1.into_bytes());
    parts.insert("xl/worksheets/sheet1.xml".into(), sh1.into_bytes());
    parts.insert("xl/worksheets/sheet2.xml".into(), sh2.into_bytes());
    let entries: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let native_hash_wb = parse_bytes(
        &build_zip(&entries),
        Some("nativehash.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let mut s_nh = EditSession::from_workbook(native_hash_wb);
    s_nh.set_cell_input(0, 1, 3, "Price").unwrap();
    assert_eq!(
        s_nh.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Price])")
    );
    assert_eq!(
        s_nh.workbook().sheets[0]
            .get_cell(2, 4)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Qty]*[@Price]")
    );
    assert_valid_ooxml_table_package(&write_xlsx(s_nh.workbook()).unwrap());
}

#[test]
fn rereview_2_escaped_brackets_bare_table_refs_and_chart_formulas() {
    let orig = build_rich_excel_table_xlsx();
    // 1. Native Excel `SUM(Sales[A'[B']])` (single-bracket escaped form) renamed -> `Price`!
    let mut parts = read_zip_parts(&orig);
    let t1 = std::str::from_utf8(&parts["xl/tables/table1.xml"])
        .unwrap()
        .replace("name=\" Cost \"", "name=\"A[B]\"")
        .replace("[ Cost ]", "[A'[B']]");
    let sh1 = std::str::from_utf8(&parts["xl/worksheets/sheet1.xml"])
        .unwrap()
        .replace("<t> Cost </t>", "<t>A[B]</t>")
        .replace("[@[ Cost ]]", "[@A'[B']]");
    let sh2 = std::str::from_utf8(&parts["xl/worksheets/sheet2.xml"])
        .unwrap()
        .replace("SUM(Sales[[ Cost ]])", "SUM(Sales[A'[B']])");
    parts.insert("xl/tables/table1.xml".into(), t1.into_bytes());
    parts.insert("xl/worksheets/sheet1.xml".into(), sh1.into_bytes());
    parts.insert("xl/worksheets/sheet2.xml".into(), sh2.into_bytes());
    let entries: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let native_brk_wb = parse_bytes(
        &build_zip(&entries),
        Some("nativebracket.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let mut s = EditSession::from_workbook(native_brk_wb);
    s.set_cell_input(0, 1, 3, "Price").unwrap();
    assert_eq!(
        s.workbook().sheets[1]
            .get_cell(0, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Sales[Price])")
    );
    assert_eq!(
        s.workbook().sheets[0]
            .get_cell(2, 4)
            .unwrap()
            .formula
            .as_deref(),
        Some("[@Qty]*[@Price]")
    );
    assert_valid_ooxml_table_package(&write_xlsx(s.workbook()).unwrap());

    // 2. Bare table reference `=SUM(Sales)`, quoted string literals untouched, and chart series!
    let mut wb = parse_bytes(&orig, Some("rich.xlsx"), &SecurityLimits::default()).unwrap();
    wb.sheets[0].charts.push(ChartModel {
        title: Some("Sales Chart".into()),
        kind: ChartKind::Column,
        series: vec![ChartSeries {
            name: Some("Total".into()),
            categories_formula: Some("Sales[Item]".into()),
            values_formula: Some("Sales[Total]".into()),
            ..ChartSeries::default()
        }],
        ..ChartModel::default()
    });
    let mut s2 = EditSession::from_workbook(wb);
    s2.set_cell_input(1, 3, 0, "=SUM(Sales)").unwrap();
    s2.set_cell_input(1, 3, 1, "=IF(A1=\"Sales[Qty]\",Sales[Qty],0)")
        .unwrap();
    let tid = s2.workbook().sheets[0].tables[0].id;
    s2.rename_table(0, tid, "Orders").unwrap();
    assert_eq!(
        s2.workbook().sheets[1]
            .get_cell(3, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(Orders)")
    );
    assert_eq!(
        s2.workbook().sheets[1]
            .get_cell(3, 1)
            .unwrap()
            .formula
            .as_deref(),
        Some("IF(A1=\"Sales[Qty]\",Orders[Qty],0)")
    );
    assert_eq!(
        s2.workbook().sheets[0].charts[0].series[0]
            .categories_formula
            .as_deref(),
        Some("Orders[Item]")
    );
    assert_eq!(
        s2.workbook().sheets[0].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("Orders[Total]")
    );

    // Column rename also updates chart series formulas!
    s2.set_cell_input(0, 1, 4, "Net").unwrap();
    assert_eq!(
        s2.workbook().sheets[0].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("Orders[Net]")
    );

    // `copy_sheet` rewrites copied chart series formulas to `Orders2`!
    let copy_idx = s2.copy_sheet(0, Some("DataCopy")).unwrap();
    assert_eq!(
        s2.workbook().sheets[copy_idx].charts[0].series[0]
            .values_formula
            .as_deref(),
        Some("Orders2[Net]")
    );

    // Deleting sheet 0 turns bare `SUM(Orders)` -> `SUM(#REF!)`!
    s2.delete_sheet(0).unwrap();
    assert_eq!(
        s2.workbook().sheets[0]
            .get_cell(3, 0)
            .unwrap()
            .formula
            .as_deref(),
        Some("SUM(#REF!)")
    );
    assert_valid_ooxml_table_package(&write_xlsx(s2.workbook()).unwrap());
}

#[test]
fn rereview_2_sref_tokenizer_property_test() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn usize(&mut self, bound: usize) -> usize {
            (self.next() as usize) % bound
        }
    }

    let alphabet: &[char] = &[
        '[', ']', '#', '\'', '@', ' ', ',', '"', 'A', 'b', '1', 'س', 'ع', 'ر', 'ج', 'د',
    ];
    let specials = ["#Data", "#All", "#Headers", "#Totals", "#This Row"];
    let mut rng = Rng(0xC0DE_5353_1234_5678);

    for case in 0..320usize {
        let name = if case < specials.len() {
            specials[case].to_string()
        } else {
            let len = 1 + rng.usize(12);
            let mut s = String::new();
            for _ in 0..len {
                s.push(alphabet[rng.usize(alphabet.len())]);
            }
            if s.trim().is_empty() {
                s.push('X');
            }
            s
        };

        let esc = escape_sref_item(&name);
        assert_eq!(unescape_sref_item(&esc), name, "case {case}: unescape");

        // 1. Escape then parse gives the exact same column name back in ALL 4 Excel forms!
        let single = format!("[{esc}]");
        assert_eq!(
            parse_sref_items(&single),
            Some(vec![SrefItem::Column(name.clone())]),
            "case {case}: single form {single:?}"
        );
        let nested = format!("[[{esc}]]");
        assert_eq!(
            parse_sref_items(&nested),
            Some(vec![SrefItem::Column(name.clone())]),
            "case {case}: nested form {nested:?}"
        );
        let at_nested = format!("[@[{esc}]]");
        assert_eq!(
            parse_sref_items(&at_nested),
            Some(vec![SrefItem::Column(name.clone())]),
            "case {case}: @nested form {at_nested:?}"
        );
        let compound = format!("[[#This Row],[{esc}]]");
        assert_eq!(
            parse_sref_items(&compound),
            Some(vec![
                SrefItem::Special("#This Row".into()),
                SrefItem::Column(name.clone())
            ]),
            "case {case}: compound form {compound:?}"
        );

        // 2. Rename changes ONLY this column's references — sibling column, real selectors,
        //    other table, and quoted strings remain untouched!
        let new_name = format!("Renamed_{case}");
        let formula = format!(
            "SUM(Sales[{esc}])+SUM(Sales[[#Data],[{esc}]])+SUM(Sales[[#Data],[Sibling]])+SUM(Other[{esc}])+LEN(\"Sales[{esc}]\")"
        );
        let rewritten = rewrite_structured_refs_in_formula(
            &formula,
            &StructuredRefRewrite::RenameColumn {
                table_name: "Sales",
                old_col: &name,
                new_col: &new_name,
                rewrite_unqualified: false,
            },
        );
        let expected = format!(
            "SUM(Sales[{new_name}])+SUM(Sales[[#Data],[{new_name}]])+SUM(Sales[[#Data],[Sibling]])+SUM(Other[{esc}])+LEN(\"Sales[{esc}]\")"
        );
        assert_eq!(
            rewritten, expected,
            "case {case} name={name:?} formula={formula:?}"
        );

        // 3. Column range `[[#Data],[Sibling]:[esc]]` renames only `esc`, leaves `Sibling`!
        let range_f = format!("SUM(Sales[[#Data],[Sibling]:[{esc}]])");
        let range_rw = rewrite_structured_refs_in_formula(
            &range_f,
            &StructuredRefRewrite::RenameColumn {
                table_name: "Sales",
                old_col: &name,
                new_col: &new_name,
                rewrite_unqualified: false,
            },
        );
        assert_eq!(
            range_rw,
            format!("SUM(Sales[[#Data],[Sibling]:[{new_name}]])"),
            "case {case}: column range"
        );
    }
}

#[test]
fn rereview_3_scoped_namespace_on_table_columns_preserves_all_uids() {
    let orig = build_rich_excel_table_xlsx();
    let mut parts = read_zip_parts(&orig);
    // Move `xmlns:xr3` from `<table>` down onto `<tableColumns>` (exact `scoped.xlsx` repro!).
    let t1 = std::str::from_utf8(&parts["xl/tables/table1.xml"])
        .unwrap()
        .replace("totalsRowCount=\"1\"", "totalsRowCount=\"1\" totalsRowShown=\"true\"")
        .replace(" showFirstColumn=\"0\"", "")
        .replace("showRowStripes=\"1\"", "showRowStripes=\"true\"")
        .replace(
            "\n       xmlns:xr3=\"http://schemas.microsoft.com/office/spreadsheetml/2016/revision3\"",
            "",
        )
        .replace(
            "<tableColumns count=\"4\">",
            "<tableColumns count=\"4\" xmlns:xr3=\"http://schemas.microsoft.com/office/spreadsheetml/2016/revision3\">",
        );
    parts.insert("xl/tables/table1.xml".into(), t1.into_bytes());
    let entries: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let scoped_bytes = build_zip(&entries);
    let wb = parse_bytes(
        &scoped_bytes,
        Some("scoped.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();

    // 1. Renaming one header must keep `xmlns:xr3` on `<tableColumns>` AND ALL 4 `xr3:uid`s!
    let mut s = EditSession::from_workbook(wb.clone());
    s.set_cell_input(0, 1, 3, "Price").unwrap();
    let saved = write_xlsx(s.workbook()).unwrap();
    let out_xml = std::str::from_utf8(&read_zip_parts(&saved)["xl/tables/table1.xml"])
        .unwrap()
        .to_string();
    assert!(out_xml.contains("totalsRowShown=\"true\""));
    assert!(!out_xml.contains("showFirstColumn="));
    assert!(out_xml.contains("showRowStripes=\"true\""));
    assert!(
        out_xml.contains(
            "xmlns:xr3=\"http://schemas.microsoft.com/office/spreadsheetml/2016/revision3\""
        ),
        "scoped xmlns:xr3 must survive: {out_xml}"
    );
    for uid in [
        "{00000001-0000-0000-0000-000000000001}",
        "{00000002-0000-0000-0000-000000000002}",
        "{00000003-0000-0000-0000-000000000003}",
        "{00000004-0000-0000-0000-000000000004}",
    ] {
        assert!(
            out_xml.contains(uid),
            "missing xr3:uid {uid} in:\n{out_xml}"
        );
    }
    assert_valid_ooxml_table_package(&saved);

    // 2. Inserting a column inside the table ALSO preserves `xmlns:xr3` and all 4 existing `xr3:uid`s!
    let mut s_ins = EditSession::from_workbook(wb);
    s_ins.insert_cols(0, 2, 1).unwrap();
    let saved_ins = write_xlsx(s_ins.workbook()).unwrap();
    let ins_xml = std::str::from_utf8(&read_zip_parts(&saved_ins)["xl/tables/table1.xml"])
        .unwrap()
        .to_string();
    assert!(ins_xml.contains("xmlns:xr3="), "{ins_xml}");
    assert!(
        ins_xml.contains("{00000004-0000-0000-0000-000000000004}"),
        "{ins_xml}"
    );
    assert_valid_ooxml_table_package(&saved_ins);
}

#[test]
fn rereview_5_nonstandard_table_part_path_and_rel_id_preserved() {
    let orig = build_rich_excel_table_xlsx();
    let mut parts = read_zip_parts(&orig);
    // Rename `table1.xml` -> `table77.xml`, `table1.xml.rels` -> `table77.xml.rels`, `rId1` -> `rId98`!
    let t1 = parts.remove("xl/tables/table1.xml").unwrap();
    let t1_rels = parts.remove("xl/tables/_rels/table1.xml.rels").unwrap();
    parts.insert("xl/tables/table77.xml".into(), t1);
    parts.insert("xl/tables/_rels/table77.xml.rels".into(), t1_rels);
    for key in [
        "[Content_Types].xml",
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/_rels/sheet1.xml.rels",
    ] {
        let txt = std::str::from_utf8(&parts[key])
            .unwrap()
            .replace("table1.xml", "table77.xml")
            .replace("rId1\"", "rId98\"");
        parts.insert(key.into(), txt.into_bytes());
    }
    let entries: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    let nonstd_bytes = build_zip(&entries);
    let wb = parse_bytes(
        &nonstd_bytes,
        Some("nonstd.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();

    // 1. Unchanged save keeps `xl/tables/table77.xml`, `table77.xml.rels`, `meta.xml`, and `rId98`!
    let saved_unchanged = write_xlsx(&wb).unwrap();
    let p1 = read_zip_parts(&saved_unchanged);
    assert!(p1.contains_key("xl/tables/table77.xml"));
    assert!(!p1.contains_key("xl/tables/table1.xml"));
    assert!(p1.contains_key("xl/tables/_rels/table77.xml.rels"));
    assert!(p1.contains_key("xl/tables/meta.xml"));
    let sh1_rels = std::str::from_utf8(&p1["xl/worksheets/_rels/sheet1.xml.rels"]).unwrap();
    assert!(
        sh1_rels.contains("Id=\"rId98\"") && sh1_rels.contains("Target=\"../tables/table77.xml\""),
        "sheet1 rels must preserve rId98 & table77.xml: {sh1_rels}"
    );
    let sh1_xml = std::str::from_utf8(&p1["xl/worksheets/sheet1.xml"]).unwrap();
    assert!(sh1_xml.contains("<tablePart r:id=\"rId98\"/>"), "{sh1_xml}");
    assert_valid_ooxml_table_package(&saved_unchanged);

    // 2. Editing a header AND creating a second table keeps `table77.xml`/`rId98` and allocates
    //    `table1.xml`/`rId1` for the new table without collisions!
    let mut s = EditSession::from_workbook(wb);
    s.set_cell_input(0, 1, 3, "Price").unwrap();
    s.set_cell_input(0, 10, 1, "K").unwrap();
    s.set_cell_input(0, 11, 1, "1").unwrap();
    s.create_table(0, 10, 1, 11, 1, TableCreateOptions::default())
        .unwrap();
    let saved_edited = write_xlsx(s.workbook()).unwrap();
    let p2 = read_zip_parts(&saved_edited);
    assert!(p2.contains_key("xl/tables/table77.xml"));
    assert!(p2.contains_key("xl/tables/table1.xml"));
    assert!(p2.contains_key("xl/tables/_rels/table77.xml.rels"));
    let sh1_rels2 = std::str::from_utf8(&p2["xl/worksheets/_rels/sheet1.xml.rels"]).unwrap();
    assert!(sh1_rels2.contains("Id=\"rId98\""), "{sh1_rels2}");
    assert!(
        sh1_rels2.contains("Target=\"../tables/table77.xml\""),
        "{sh1_rels2}"
    );
    assert!(
        sh1_rels2.contains("Target=\"../tables/table1.xml\""),
        "{sh1_rels2}"
    );
    assert_valid_ooxml_table_package(&saved_edited);
}

#[test]
fn copied_tables_keep_scoped_relationships_and_share_metadata() {
    let orig = build_rich_excel_table_xlsx();
    let parts = read_zip_parts(&orig);
    let mut session = EditSession::from_workbook(
        parse_bytes(&orig, Some("input.xlsx"), &SecurityLimits::default()).unwrap(),
    );
    let mut source = 0;
    for count in 2..=3 {
        source = session
            .copy_sheet(source, Some(&format!("Copy{count}")))
            .unwrap();
        let saved = write_xlsx(session.workbook()).unwrap();
        let out = read_zip_parts(&saved);
        for i in 1..=count {
            assert_eq!(
                out[&format!("xl/tables/_rels/table{i}.xml.rels")],
                parts["xl/tables/_rels/table1.xml.rels"]
            );
            assert!(out.contains_key(&format!("xl/tables/table{i}.xml")));
        }
        assert_eq!(out["xl/tables/meta.xml"], parts["xl/tables/meta.xml"]);
        assert!(std::str::from_utf8(&out["[Content_Types].xml"])
            .unwrap()
            .contains("application/vnd.example.table-meta+xml"));
    }
}

#[test]
fn large_table_counts_round_trip_without_losing_cells_or_table_parts() {
    let limits = SecurityLimits::default();
    let mut wb = parse_bytes(&build_rich_excel_table_xlsx(), Some("input.xlsx"), &limits).unwrap();
    let mut template = wb.sheets[0].tables[0].clone();
    template.raw_part = None;
    template.autofilter = None;
    template.sort_state_xml = None;
    for count in [513, 2500] {
        for i in wb.sheets[0].tables.len()..count {
            let mut t = template.clone();
            t.id = i as u32 + 1;
            t.name = format!("Sales_{i}");
            t.display_name = t.name.clone();
            t.range.start_row += i as u32 * 5;
            t.range.end_row += i as u32 * 5;
            wb.sheets[0].tables.push(t);
        }
        let bytes = write_xlsx(&wb).unwrap();
        let parsed = parse_bytes(&bytes, Some("many.xlsx"), &limits).unwrap();
        assert_eq!(parsed.sheets[0].tables.len(), count);
        assert!(parsed.sheets[0].get_cell(1, 1).is_some());
        let out = read_zip_parts(&write_xlsx(&parsed).unwrap());
        for (k, data) in read_zip_parts(&bytes) {
            if k.starts_with("xl/tables/") {
                assert_eq!(data, out[&k], "{k}");
            }
        }
    }
}

#[test]
fn store_empty_selector_only_for_unshadowed_bare_table_names() {
    let mut wb = parse_bytes(
        &build_rich_excel_table_xlsx(),
        Some("input.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    wb.defined_names.insert("SalesTax".into(), "42".into());
    let mut session = EditSession::from_workbook(wb);
    session
        .set_cell_input(
            1,
            3,
            0,
            "=SUM(Sales)+SalesTax+Sales!A1+'Sales'!A1+\"Sales\"",
        )
        .unwrap();
    for name in ["Sales", "Orders"] {
        if name == "Orders" {
            session.rename_table(0, 1, name).unwrap();
        }
        let parts = read_zip_parts(&write_xlsx(session.workbook()).unwrap());
        let xml = std::str::from_utf8(&parts["xl/worksheets/sheet2.xml"]).unwrap();
        let doc = roxmltree::Document::parse(xml).unwrap();
        let expected = format!("SUM({name}[])+SalesTax+Sales!A1+'Sales'!A1+\"Sales\"");
        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name("f") && n.text() == Some(expected.as_str())),
            "{xml}"
        );
    }
}

#[test]
fn a_local_name_shadows_only_the_bare_table_reference() {
    let mut parts = read_zip_parts(&build_rich_excel_table_xlsx());
    let workbook = std::str::from_utf8(&parts["xl/workbook.xml"])
        .unwrap()
        .replace(
            "</definedNames>",
            r#"<definedName name="Sales" localSheetId="1">42</definedName></definedNames>"#,
        );
    parts.insert("xl/workbook.xml".into(), workbook.into_bytes());
    let entries: Vec<_> = parts
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let wb = parse_bytes(
        &build_zip(&entries),
        Some("local.xlsx"),
        &SecurityLimits::default(),
    )
    .unwrap();
    let mut session = EditSession::from_workbook(wb);
    session
        .set_cell_input(1, 3, 0, "=SUM(Sales)+SUM(Sales[Qty])")
        .unwrap();
    session.rename_table(0, 1, "Orders").unwrap();
    let out = read_zip_parts(&write_xlsx(session.workbook()).unwrap());
    assert!(std::str::from_utf8(&out["xl/worksheets/sheet2.xml"])
        .unwrap()
        .contains("SUM(Sales)+SUM(Orders[Qty])"));
}
