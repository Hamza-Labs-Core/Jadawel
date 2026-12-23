//! Regression tests reproducing every finding from the Astra & Claude reviews.
//! Neutral fixtures (`example.test`) only.

use std::io::Write;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{GridLayout, Viewport};
use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::numfmt::format_value;
use jadawel_core::text::MetricTextMeasurer;
use jadawel_core::{parse_bytes, SecurityLimits};

fn zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cur.into_inner()
}

const WB: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
const WB_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

fn value_bytes(v: &CellValue) -> usize {
    match v {
        CellValue::Text(s) => s.len(),
        CellValue::RichText(r) => r.iter().map(|x| x.text.len()).sum(),
        _ => 0,
    }
}

/// #1a: sharedStrings 1 MiB string referenced by 400 cells must not amplify resident memory.
#[test]
fn repro_shared_string_amplification() {
    let big = "A".repeat(1 << 20);
    let sst = format!(
        r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>{big}</t></si></sst>"#
    );
    let mut cells = String::new();
    for r in 1..=400 {
        cells.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#
        ));
    }
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{cells}</sheetData></worksheet>"#
    );
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/sharedStrings.xml", sst.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let unique_ptrs: std::collections::HashSet<*const u8> = wb.sheets[0]
        .cells
        .values()
        .filter_map(|c| match &c.value {
            CellValue::Text(s) => Some(s.as_ptr()),
            _ => None,
        })
        .collect();
    assert_eq!(
        unique_ptrs.len(),
        1,
        "shared string should be shared via Arc<str>, got {} distinct heap buffers",
        unique_ptrs.len()
    );
}

/// #1b: styles.xml 1 MiB font name referenced by 400 cellXfs must not amplify memory.
#[test]
fn repro_style_font_amplification() {
    let big = "F".repeat(1 << 20);
    let xfs: String = (0..400).map(|_| r#"<xf fontId="0"/>"#).collect();
    let styles = format!(
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts><font><name val="{big}"/></font></fonts><cellXfs>{xfs}</cellXfs></styleSheet>"#
    );
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let unique_ptrs: std::collections::HashSet<*const u8> =
        wb.styles.iter().map(|s| s.font.family.as_ptr()).collect();
    assert_eq!(
        unique_ptrs.len(),
        1,
        "style font family should be shared via Arc<str>, got {} distinct buffers",
        unique_ptrs.len()
    );
}

/// #1c: ODS number-columns-repeated must share text via Arc<str> (no 4000x clone amplification).
#[test]
fn repro_ods_repeat_text_amplification() {
    let big = "B".repeat(100 * 1024);
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row table:number-rows-repeated="4"><table:table-cell office:value-type="string" table:number-columns-repeated="1024"><text:p>{big}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
    );
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default()).unwrap();
    let unique_ptrs: std::collections::HashSet<*const u8> = wb.sheets[0]
        .cells
        .values()
        .filter_map(|c| match &c.value {
            CellValue::Text(s) => Some(s.as_ptr()),
            _ => None,
        })
        .collect();
    assert_eq!(
        unique_ptrs.len(),
        1,
        "ODS repeated text should share one Arc<str>, got {} buffers",
        unique_ptrs.len()
    );
}

/// #1d: Hyperlinks must count toward max_materialized_cells.
#[test]
fn repro_hyperlinks_bypass_cell_cap() {
    let mut links = String::new();
    for r in 1..=100 {
        links.push_str(&format!(
            r#"<hyperlink ref="A{r}" location="S!A1" display="x"/>"#
        ));
    }
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/><hyperlinks>{links}</hyperlinks></worksheet>"#
    );
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let limits = SecurityLimits {
        max_materialized_cells: 10,
        ..Default::default()
    };
    let res = parse_bytes(&z, Some("example.test.xlsx"), &limits);
    assert!(res.is_err(), "cap of 10 cells was bypassed by hyperlinks");
}

/// #2a: Freeze pane at last row must clamp to visible viewport (not emit 2M commands).
#[test]
fn repro_freeze_pane_frame_dos() {
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"><pane ySplit="1048575" topLeftCell="A1048576" state="frozen"/></sheetView></sheetViews><sheetData><row r="1048576"><c r="A1048576"><v>1</v></c></row></sheetData></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let dl = layout.build_display_list(&wb, sh, &Viewport::default(), &MetricTextMeasurer);
    assert!(
        dl.commands.len() < 10_000,
        "freeze pane DoS: {} commands per frame",
        dl.commands.len()
    );
}

#[cfg(not(target_arch = "wasm32"))]
/// #2b: 100,000 overlapping merges must not stall frame layout.
#[test]
fn repro_merge_scan_frame_dos() {
    let mut m = String::new();
    for _ in 0..100_000 {
        m.push_str(r#"<mergeCell ref="A1:Z60"/>"#);
    }
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/><mergeCells>{m}</mergeCells></worksheet>"#
    );
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let t = Instant::now();
    let _ = layout.build_display_list(&wb, sh, &Viewport::default(), &MetricTextMeasurer);
    let el = t.elapsed();
    assert!(el.as_millis() < 100, "merge scan frame took {el:?}");
}

/// #4a: Hostile u32::MAX ODS span on row 0 or row 1 must not overflow or panic in debug builds.
#[test]
fn repro_ods_span_overflow() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell/></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="1" table:number-rows-spanned="4294967295" table:number-columns-spanned="4294967295"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default()).unwrap();
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let _ = layout.build_display_list(&wb, sh, &Viewport::default(), &MetricTextMeasurer);
}

/// #4b: Hostile u32::MAX drawing anchor in XLSX must not overflow or panic in debug builds.
#[test]
fn repro_xlsx_drawing_anchor_overflow() {
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData/><drawing r:id="rId1"/></worksheet>"#;
    let srels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="x/drawing" Target="../drawings/drawing1.xml"/></Relationships>"#;
    let drawing = r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing"><xdr:oneCellAnchor><xdr:from><xdr:col>4294967295</xdr:col><xdr:row>4294967295</xdr:row></xdr:from><xdr:pic/></xdr:oneCellAnchor></xdr:wsDr>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", srels.as_bytes()),
        ("xl/drawings/drawing1.xml", drawing.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let sh = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sh);
    let _ = layout.build_display_list(&wb, sh, &Viewport::default(), &MetricTextMeasurer);
}

/// #5: ODS row repeats with many empty cells must not re-walk XML nodes and stall CPU.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repro_ods_row_repeat_cpu() {
    let empties: String = (0..50_000).map(|_| "<table:table-cell/>").collect();
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row table:number-rows-repeated="1000"><table:table-cell office:value-type="float" office:value="1"/>{empties}</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
    );
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let t = Instant::now();
    let _ = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default());
    let el = t.elapsed();
    assert!(el.as_secs_f64() < 1.0, "ODS row repeat parse took {el:?}");
}

/// #6a: Formula `&` and CONCAT must cap cell text at 32,767 characters.
#[test]
fn repro_concat_doubling() {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut sh = Sheet::new("S");
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("x".repeat(1024).into()),
            ..Default::default()
        },
    );
    for r in 1..=16u32 {
        sh.set_cell(
            r,
            0,
            Cell {
                formula: Some(format!("A{r}&A{r}").into()),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sh);
    let _ = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    let len = value_bytes(&wb.sheets[0].get_cell(16, 0).unwrap().value);
    assert!(len <= 32_767, "A17 is {len} bytes; Excel caps at 32,767");
}

/// #6b & #6c: Dependency graph build must obey EvalLimits budget, and #LIMIT! must never overwrite good cached values.
#[test]
fn repro_dependency_graph_budget_and_preserve_cached_values() {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut sh = Sheet::new("S");
    for r in 0..4000u32 {
        sh.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Number(1.0),
                ..Default::default()
            },
        );
        sh.set_cell(
            r,
            1,
            Cell {
                value: CellValue::Number(4000.0),
                // A range of its own for each, so no total can be used twice.
                formula: Some(format!("SUM(A1:A{})", 1_048_576 - r).into()),
                ..Default::default()
            },
        );
    }
    wb.sheets.push(sh);
    let limits = EvalLimits {
        max_steps: 50_000,
        max_duration: Duration::from_millis(200),
        ..Default::default()
    };
    #[cfg(not(target_arch = "wasm32"))]
    let t = Instant::now();
    let rep = recalculate_workbook(&mut wb, &limits).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let el = t.elapsed();
        assert!(
            el.as_secs_f64() < 1.0,
            "recalc took {el:?} against 200ms budget"
        );
    }
    assert!(rep.timed_out);
    // Good cached values must NOT be overwritten with #LIMIT!
    assert_eq!(
        wb.sheets[0].get_cell(3999, 1).unwrap().value,
        CellValue::Number(4000.0),
        "timed-out recalc overwrote cached value!"
    );
}

/// #8: Shared formulas with Arabic literals or Arabic sheet names must preserve UTF-8.
#[test]
fn repro_shared_formula_utf8_mojibake() {
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
<row r="1"><c r="B1"><f t="shared" ref="B1:B2" si="0">IF(A1&gt;0,"نعم","لا")</f><v>0</v></c></row>
<row r="2"><c r="B2"><f t="shared" si="0"/><v>0</v></c></row>
</sheetData></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let f = wb.sheets[0]
        .get_cell(1, 1)
        .unwrap()
        .formula
        .clone()
        .unwrap();
    assert_eq!(f.as_ref(), r#"IF(A2>0,"نعم","لا")"#);
}

/// #9: ODS repeated columns (>1024) must not silently lose the 1025th cell.
#[test]
fn repro_ods_repeat_over_1024_preserves_cells() {
    let content = br#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="Data"><table:table-row><table:table-cell office:value-type="float" office:value="7" table:number-columns-repeated="1025"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content),
    ]);
    let wb = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].cells.len(), 1025);
}

/// #10a: t="d" ISO date/time respects date1904 and fractional time.
#[test]
fn repro_iso_date_cell_1904_and_time() {
    let wb_xml = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><workbookPr date1904="1"/><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs></styleSheet>"#;
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="d" s="1"><v>2024-03-15</v></c><c r="B1" t="d"><v>1904-01-01T12:00:00</v></c></row></sheetData></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let txt = wb.sheets[0].formatted_cell_text(0, 0, &wb);
    assert_eq!(txt, "2024-03-15");
    assert_eq!(
        wb.sheets[0].get_cell(0, 1).unwrap().value,
        CellValue::Number(0.5)
    );
}

/// #10b: Serial 60 displays as 1900-02-29; LCID calendar 0x01 is Gregorian.
#[test]
fn repro_serial_60_and_lcid_01_gregorian() {
    assert_eq!(
        format_value(&CellValue::Number(60.0), Some("yyyy-mm-dd"), false).text,
        "1900-02-29"
    );
    let greg_ar = format_value(
        &CellValue::Number(45366.0),
        Some("[$-1010401]dd/mm/yyyy"),
        false,
    )
    .text;
    assert!(
        greg_ar.contains("2024") || greg_ar.contains("٢٠٢٤"),
        "LCID 0x01 should be Gregorian, got {greg_ar}"
    );
    assert_eq!(
        format_value(
            &CellValue::Number(46071.0),
            Some("[$-010409]yyyy-mm-dd"),
            false
        )
        .text,
        "2026-02-18"
    );
}

/// #11: TSV wider than 257 columns must not silently drop column 258.
#[test]
fn repro_tsv_width_over_257() {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(Sheet::new("S"));
    let tsv = wb.sheets[0].range_to_tsv(0, 0, 0, 257, &wb);
    assert_eq!(tsv.split('\t').count(), 258);
}

/// #13: Conditional sections, thousands scaling before literals, and single-section `@` text format.
#[test]
fn repro_numfmt_conditional_scaling_and_single_at() {
    let code = r#"[>=1000000]0.0,,"M";[>=1000]0.0,"K";0"#;
    assert_eq!(
        format_value(&CellValue::Number(2_500_000.0), Some(code), false).text,
        "2.5M"
    );
    assert_eq!(
        format_value(&CellValue::Number(2_500.0), Some(code), false).text,
        "2.5K"
    );
    assert_eq!(
        format_value(&CellValue::Number(25.0), Some(code), false).text,
        "25"
    );

    assert_eq!(
        format_value(&CellValue::Number(5.0), Some("[>=100]0.00;[<100]0"), false).text,
        "5"
    );
    assert_eq!(
        format_value(&CellValue::Text("abc".into()), Some(r#""ID-"@"#), false).text,
        "ID-abc"
    );
}

/// #15: the column width formula of ECMA-376 18.3.1.13. The widths in a file have 5 px of
/// padding in them: 64 px is 9.140625 there and 8.43 in the window of Excel.
#[test]
fn repro_column_width_mdw() {
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cols><col min="1" max="1" width="9.140625" customWidth="1"/><col min="2" max="2" width="20.7109375" customWidth="1"/></cols><sheetData/></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    let a = wb.sheets[0].col_width_px(0);
    let b = wb.sheets[0].col_width_px(1);
    assert!(
        a == 64.0 && b == 145.0,
        "expected 64 and 145, got {a} and {b}"
    );
}

/// #16: CSV UTF-16 without BOM & blank line preservation.
#[test]
fn repro_csv_utf16_no_bom_and_blank_lines() {
    let s = "الاسم,المبلغ\nمحمد,100\n";
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let wb = parse_bytes(&bytes, Some("example.test.csv"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].formatted_cell_text(0, 0, &wb), "الاسم");

    let wb2 = parse_bytes(
        b"a\n\nb\n",
        Some("example.test.csv"),
        &SecurityLimits::default(),
    )
    .unwrap();
    assert_eq!(wb2.sheets[0].formatted_cell_text(2, 0, &wb2), "b");
}

/// #9b: ODS >64 hidden empty rows preserve hidden visibility, and >MAX_COL_INDEX sets truncated flag.
#[test]
fn repro_ods_hidden_rows_over_64_and_truncation_flag() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="S" table:protected="true"><table:table-row table:visibility="collapse" table:number-rows-repeated="500"><table:table-cell/></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="42"/></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="1" table:number-columns-repeated="20000"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default()).unwrap();
    let sh = &wb.sheets[0];
    assert!(sh.protected, "table:protected should be preserved");
    assert!(sh.is_row_hidden(0));
    assert!(sh.is_row_hidden(499), "row 499 (>64) must remain hidden");
    assert!(!sh.is_row_hidden(500));
    assert_eq!(sh.get_cell(500, 0).unwrap().value, CellValue::Number(42.0));
    assert!(
        sh.truncated,
        "exceeding col limit should mark sheet.truncated"
    );
    assert!(!wb.truncation_warnings.is_empty());
}

/// #10c: ODS ISO date-value preserves time-of-day and respects date1904.
#[test]
fn repro_ods_iso_datetime() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell office:value-type="date" office:date-value="2024-03-15T12:00:00"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#;
    let z = zip_stored(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let wb = parse_bytes(&z, Some("example.test.ods"), &SecurityLimits::default()).unwrap();
    let serial = wb.sheets[0].get_cell(0, 0).unwrap().value.as_f64().unwrap();
    assert!(
        (serial - 45366.5).abs() < 1e-6,
        "expected 45366.5, got {serial}"
    );
}

/// #15b: HLS theme tint, custom indexedColors, dxfs, array formula range, shared-formula follower before anchor.
#[test]
fn repro_hls_tint_palette_dxfs_array_and_unordered_shared_formula() {
    use jadawel_core::model::Color;
    // HLS luminance tint test: pure blue (0, 0, 255) with tint +0.5 -> L moves from 0.5 to 0.75 -> (128, 128, 255)
    let tinted = Color::rgb(0, 0, 255).with_tint(0.5);
    assert!(
        (tinted.r as i32 - 128).abs() <= 1 && (tinted.g as i32 - 128).abs() <= 1 && tinted.b == 255,
        "got {tinted:?}"
    );

    let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
      <colors><indexedColors><rgbColor rgb="FF112233"/><rgbColor rgb="FF445566"/></indexedColors></colors>
      <fonts><font><color indexed="1"/><name val="Arial"/></font></fonts>
      <fills><fill><patternFill patternType="none"/></fill></fills>
      <borders><border/></borders>
      <cellXfs><xf fontId="0"/></cellXfs>
      <dxfs><dxf><font><b/><color rgb="FFAA0000"/></font><fill><patternFill><bgColor rgb="FFFFFF00"/></patternFill></fill></dxf></dxfs>
    </styleSheet>"#;
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
      <row r="1"><c r="A1"><v>10</v></c><c r="B1"><f t="shared" si="0"/><v>20</v></c></row>
      <row r="2"><c r="A2"><v>5</v></c><c r="B2"><f t="shared" ref="B1:B2" si="0">A2*2</f><v>10</v></c></row>
      <row r="3"><c r="C3"><f t="array" ref="C3:C4">A1+A2</f><v>15</v></c></row>
    </sheetData></worksheet>"#;
    let z = zip_stored(&[
        ("xl/workbook.xml", WB.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ]);
    let mut wb = parse_bytes(&z, Some("example.test.xlsx"), &SecurityLimits::default()).unwrap();
    // Custom indexed palette applied to font color
    assert_eq!(wb.style(0).font.color, Some(Color::rgb(0x44, 0x55, 0x66)));
    // DXF parsed
    assert_eq!(wb.dxfs.len(), 1);
    assert!(wb.dxfs[0].font.bold);
    assert_eq!(
        wb.dxfs[0].fill.background,
        Some(Color::rgb(0xFF, 0xFF, 0x00))
    );
    // Shared formula follower appearing BEFORE anchor was resolved!
    assert_eq!(
        wb.sheets[0].get_cell(0, 1).unwrap().formula.as_deref(),
        Some("A1*2")
    );
    // Array formula range preserved & evaluated across C3:C4
    assert!(wb.sheets[0].get_cell(2, 2).unwrap().array_range.is_some());
    recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(
        wb.sheets[0].get_cell(2, 2).unwrap().value,
        CellValue::Number(15.0)
    );
    assert_eq!(
        wb.sheets[0].get_cell(3, 2).unwrap().value,
        CellValue::Number(15.0)
    );
}

/// #14 & #18: General alignment respects explicit LTR readingOrder on RTL sheet; hit_test resolves merged anchor.
#[test]
fn repro_ltr_reading_order_on_rtl_sheet_and_merged_hit_test() {
    use jadawel_core::layout::DisplayCommand;
    use jadawel_core::model::{CellStyle, HorizontalAlign, MergedRange};
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    let mut s_ltr = CellStyle::default();
    s_ltr.alignment.reading_order = 1; // Explicit LTR
    let style_id = wb.add_style(s_ltr);

    let mut sh = Sheet::new("عربي");
    sh.right_to_left = true;
    sh.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Text("ABC-123".into()),
            style_id,
            ..Default::default()
        },
    );
    sh.merged_cells.push(MergedRange {
        start_row: 2,
        start_col: 1,
        end_row: 4,
        end_col: 3,
    });
    wb.sheets.push(sh);

    let layout = GridLayout::for_sheet(&wb.sheets[0]);
    let vp = Viewport::default();
    let dl = layout.build_display_list(&wb, &wb.sheets[0], &vp, &MetricTextMeasurer);
    let (h_align, style) = dl
        .commands
        .iter()
        .find_map(|c| match c {
            DisplayCommand::DrawText {
                text,
                style,
                h_align,
                ..
            } if text == "ABC-123" => Some((*h_align, style.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        h_align,
        HorizontalAlign::Left,
        "explicit LTR readingOrder=1 must align Left even on RTL sheet"
    );
    assert!(!style.rtl);

    // Hit-test inside merged cell (row 3, col 2) on RTL sheet must return anchor (2, 1)
    let hdr_w = dl.header_col_width;
    let hdr_h = dl.header_row_height;
    let x_col2 = (vp.width - hdr_w) - layout.col_offset(2) as f32 - 10.0;
    let y_row3 = hdr_h + layout.row_offset(3) as f32 + 10.0;
    let hit = layout.hit_test(x_col2, y_row3, &vp);
    assert_eq!(
        hit,
        Some((2, 1)),
        "merged hit_test must resolve to anchor (2, 1)"
    );
}

/// #19: Forged central-directory ZIP declaring tiny uncompressed size while actual deflate stream exceeds cap.
#[test]
fn repro_forged_central_directory_zip() {
    // Build a legitimate deflated ZIP containing 500 KiB of 'A'
    let big = vec![b'A'; 512 * 1024];
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("xl/workbook.xml", opts).unwrap();
        zw.write_all(WB.as_bytes()).unwrap();
        zw.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
        zw.write_all(&big).unwrap();
        zw.finish().unwrap();
    }
    let mut bytes = cur.into_inner();
    // Locate the second Central Directory File Header (PK\x01\x02) and forge its uncompressed_size (offset +24..+28) to 10 bytes
    let sig = b"PK\x01\x02";
    let positions: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(i, w)| if w == sig { Some(i) } else { None })
        .collect();
    assert_eq!(positions.len(), 2);
    let cd2 = positions[1];
    bytes[cd2 + 24..cd2 + 28].copy_from_slice(&10u32.to_le_bytes());

    let limits = SecurityLimits {
        max_entry_uncompressed_bytes: 64 * 1024,
        max_compression_ratio: 10_000.0, // isolate uncompressed-bytes cap from ratio check
        ..Default::default()
    };
    let res = parse_bytes(&bytes, Some("example.test.xlsx"), &limits);
    assert!(
        res.is_err(),
        "forged central directory ZIP must be rejected when stream exceeds cap"
    );
}
