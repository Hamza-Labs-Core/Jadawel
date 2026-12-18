use std::io::Write;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::{CellValue, ChartKind, HorizontalAlign};
use jadawel_core::{parse_bytes, SecurityLimits, SourceFormat};

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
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

#[test]
fn xlsx_arabic_rtl_rich_text_styles_merged_freeze_hyperlinks_charts_and_recalc() {
    let wb_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="الميزانية" sheetId="1" r:id="rId1"/>
  </sheets>
  <externalReferences>
    <externalReference r:id="rId9"/>
  </externalReferences>
</workbook>"#;

    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLink" Target="https://evil.example/ext.xlsx" TargetMode="External"/>
</Relationships>"#;

    let shared_strings = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="4" uniqueCount="4">
  <si><t>تقرير المبيعات الربعي</t></si>
  <si>
    <r><rPr><b/><color rgb="FF1A237E"/></rPr><t>البند </t></r>
    <r><rPr><i/></rPr><t>(ريال)</t></r>
  </si>
  <si><t>المجموع</t></si>
  <si><t>الموقع الرسمي</t></si>
</sst>"#;

    let styles_xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="2">
    <numFmt numFmtId="164" formatCode="#,##0.00 &quot;ر.س&quot;"/>
    <numFmt numFmtId="165" formatCode="B2dd mmmm yyyy"/>
  </numFmts>
  <fonts count="2">
    <font><sz val="11"/><name val="Carlito"/></font>
    <font><b/><sz val="14"/><color rgb="FFFFFFFF"/><name val="Noto Naskh Arabic"/></font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FF2A00E0"/></patternFill></fill>
  </fills>
  <borders count="2">
    <border/>
    <border>
      <left style="thin"><color rgb="FF333333"/></left>
      <right style="thin"><color rgb="FF333333"/></right>
      <top style="medium"><color rgb="FF2A00E0"/></top>
      <bottom style="thin"><color rgb="FF333333"/></bottom>
    </border>
  </borders>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
    <xf numFmtId="0" fontId="1" fillId="2" borderId="1">
      <alignment horizontal="center" vertical="center" wrapText="1" textRotation="15" readingOrder="2"/>
    </xf>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="1"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="0"/>
  </cellXfs>
</styleSheet>"##;

    // 46071 = 2026-02-18 CE = 1 Ramadan 1447 AH
    let sheet1_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
           xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheetViews>
    <sheetView tabSelected="1" rightToLeft="1" workbookViewId="0">
      <pane xSplit="1" ySplit="2" topLeftCell="B3" state="frozen"/>
    </sheetView>
  </sheetViews>
  <cols>
    <col min="1" max="1" width="24" customWidth="1"/>
    <col min="4" max="4" width="12" hidden="1"/>
  </cols>
  <sheetData>
    <row r="1" ht="30" customHeight="1">
      <c r="A1" s="1" t="s"><v>0</v></c>
    </row>
    <row r="2">
      <c r="A2" t="s"><v>1</v></c>
      <c r="B2" s="2"><v>1250.5</v></c>
      <c r="C2" s="3"><v>46071</v></c>
    </row>
    <row r="3">
      <c r="A3" t="s"><v>2</v></c>
      <c r="B3" s="2"><v>749.5</v></c>
    </row>
    <row r="4">
      <c r="A4" t="s"><v>3</v></c>
      <c r="B4" s="2"><f>SUM(B2:B3)</f><v>2000</v></c>
      <c r="C4"><f>B4*0.15</f><v>300</v></c>
    </row>
    <row r="5" hidden="1">
      <c r="A5"><v>999</v></c>
    </row>
  </sheetData>
  <mergeCells count="1">
    <mergeCell ref="A1:C1"/>
  </mergeCells>
  <hyperlinks>
    <hyperlink ref="A4" r:id="rIdLink1" tooltip="Visit site"/>
  </hyperlinks>
  <drawing r:id="rIdDraw1"/>
</worksheet>"#;

    let sheet1_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLink1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://hamzalabs.example" TargetMode="External"/>
  <Relationship Id="rIdDraw1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing" Target="../drawings/drawing1.xml"/>
</Relationships>"#;

    let drawing_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing"
          xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
          xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <xdr:twoCellAnchor>
    <xdr:from><xdr:col>0</xdr:col><xdr:row>6</xdr:row></xdr:from>
    <xdr:to><xdr:col>2</xdr:col><xdr:row>12</xdr:row></xdr:to>
    <xdr:pic>
      <xdr:nvPicPr><xdr:cNvPr id="2" name="CompanyLogo" descr="Arabic logo"/></xdr:nvPicPr>
      <xdr:blipFill><a:blip r:embed="rIdImg1"/></xdr:blipFill>
    </xdr:pic>
  </xdr:twoCellAnchor>
  <xdr:twoCellAnchor>
    <xdr:from><xdr:col>3</xdr:col><xdr:row>6</xdr:row></xdr:from>
    <xdr:to><xdr:col>7</xdr:col><xdr:row>16</xdr:row></xdr:to>
    <xdr:graphicFrame>
      <a:graphic><a:graphicData><c:chart r:id="rIdChart1"/></a:graphicData></a:graphic>
    </xdr:graphicFrame>
  </xdr:twoCellAnchor>
</xdr:wsDr>"#;

    let drawing_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/logo.png"/>
  <Relationship Id="rIdChart1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
</Relationships>"#;

    let chart_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"
              xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <c:chart>
    <c:title><c:tx><c:rich><a:p><a:r><a:t>إيرادات الربع الأول</a:t></a:r></a:p></c:rich></c:tx></c:title>
    <c:plotArea>
      <c:barChart>
        <c:barDir val="col"/>
        <c:ser>
          <c:tx><c:v>المبيعات</c:v></c:tx>
          <c:cat><c:strRef><c:f>الميزانية!$A$2:$A$3</c:f><c:strCache><c:pt idx="0"><c:v>يناير</c:v></c:pt><c:pt idx="1"><c:v>فبراير</c:v></c:pt></c:strCache></c:strRef></c:cat>
          <c:val><c:numRef><c:f>الميزانية!$B$2:$B$3</c:f><c:numCache><c:pt idx="0"><c:v>1250.5</c:v></c:pt><c:pt idx="1"><c:v>749.5</c:v></c:pt></c:numCache></c:numRef></c:val>
        </c:ser>
      </c:barChart>
    </c:plotArea>
    <c:legend/>
  </c:chart>
</c:chartSpace>"#;

    let bytes = build_zip(&[
        ("xl/workbook.xml", wb_xml.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/sharedStrings.xml", shared_strings.as_bytes()),
        ("xl/styles.xml", styles_xml.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1_xml.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            sheet1_rels.as_bytes(),
        ),
        ("xl/drawings/drawing1.xml", drawing_xml.as_bytes()),
        (
            "xl/drawings/_rels/drawing1.xml.rels",
            drawing_rels.as_bytes(),
        ),
        ("xl/charts/chart1.xml", chart_xml.as_bytes()),
        // Active macro / OLE / ActiveX parts MUST be ignored without failing!
        ("xl/vbaProject.bin", b"FAKE_VBA_MACRO_BYTES"),
        ("xl/embeddings/oleObject1.bin", b"FAKE_OLE"),
        ("xl/activeX/activeX1.xml", b"<ocx/>"),
    ]);

    let mut wb = parse_bytes(&bytes, Some("budget.xlsm"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.source_format, SourceFormat::Xlsx);
    assert_eq!(wb.ignored_active_parts.len(), 3);
    assert!(!wb.external_references.is_empty());

    let sheet = &wb.sheets[0];
    assert_eq!(sheet.name, "الميزانية");
    assert!(sheet.right_to_left);
    assert_eq!(sheet.freeze_panes.frozen_rows, 2);
    assert_eq!(sheet.freeze_panes.frozen_cols, 1);
    assert_eq!(sheet.merged_cells.len(), 1);
    assert!(sheet.is_col_hidden(3));
    assert!(sheet.is_row_hidden(4));

    // Check rich text
    assert!(matches!(
        sheet.get_cell(1, 0).unwrap().value,
        CellValue::RichText(_)
    ));
    assert_eq!(sheet.formatted_cell_text(1, 0, &wb), "البند (ريال)");

    // Check style alignment & rotation
    let title_style = wb.style(sheet.get_cell(0, 0).unwrap().style_id);
    assert_eq!(title_style.alignment.horizontal, HorizontalAlign::Center);
    assert!(title_style.alignment.wrap_text);
    assert_eq!(title_style.alignment.text_rotation, 15);
    assert!(title_style.font.bold);

    // Check custom currency & Hijri date formatting
    assert_eq!(sheet.formatted_cell_text(1, 1, &wb), "1,250.50 ر.س");
    let hijri_display = sheet.formatted_cell_text(1, 2, &wb);
    assert!(
        hijri_display.contains("1447"),
        "expected Hijri year 1447 in '{hijri_display}'"
    );

    // Check hyperlink (inert external link)
    let hl = sheet.get_cell(3, 0).unwrap().hyperlink.as_ref().unwrap();
    assert!(hl.is_external);
    assert_eq!(hl.target.as_ref(), "https://hamzalabs.example");

    // Check image placeholder & chart model
    assert_eq!(sheet.images.len(), 1);
    assert_eq!(sheet.images[0].name, "CompanyLogo");
    assert_eq!(sheet.charts.len(), 1);
    assert_eq!(sheet.charts[0].kind, ChartKind::Column);
    assert_eq!(sheet.charts[0].title.as_deref(), Some("إيرادات الربع الأول"));
    assert_eq!(sheet.charts[0].series.len(), 1);
    assert_eq!(sheet.charts[0].series[0].cached_values, vec![1250.5, 749.5]);

    // Capture cached formula values, then overwrite with wrong values and verify recalculation matches!
    let cached_b4 = wb.sheets[0].get_cell(3, 1).unwrap().value.clone();
    let cached_c4 = wb.sheets[0].get_cell(3, 2).unwrap().value.clone();
    assert_eq!(cached_b4, CellValue::Number(2000.0));
    assert_eq!(cached_c4, CellValue::Number(300.0));

    wb.sheets[0].get_cell_mut(3, 1).unwrap().value = CellValue::Empty;
    wb.sheets[0].get_cell_mut(3, 2).unwrap().value = CellValue::Empty;
    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(report.evaluated_cells, 2);
    assert_eq!(wb.sheets[0].get_cell(3, 1).unwrap().value, cached_b4);
    assert_eq!(wb.sheets[0].get_cell(3, 2).unwrap().value, cached_c4);
}
