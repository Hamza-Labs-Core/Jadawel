use std::io::Write;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::CellValue;
use jadawel_core::{parse_bytes, SecurityLimits, SourceFormat};

fn build_ods(content_xml: &str, settings_xml: Option<&str>) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("mimetype", opts).unwrap();
        zw.write_all(b"application/vnd.oasis.opendocument.spreadsheet")
            .unwrap();
        zw.start_file("content.xml", opts).unwrap();
        zw.write_all(content_xml.as_bytes()).unwrap();
        if let Some(s) = settings_xml {
            zw.start_file("settings.xml", opts).unwrap();
            zw.write_all(s.as_bytes()).unwrap();
        }
        zw.finish().unwrap();
    }
    cursor.into_inner()
}

#[test]
fn ods_parses_rtl_merged_formulas_styles_and_recalc_matches_cached() {
    let content = r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"
    xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:automatic-styles>
    <number:currency-style style:name="N104">
      <number:currency-symbol>ر.س</number:currency-symbol>
      <number:number number:decimal-places="2" number:grouping="true"/>
    </number:currency-style>
    <style:style style:name="ta1" style:family="table">
      <style:table-properties style:writing-mode="rl-tb"/>
    </style:style>
    <style:style style:name="co1" style:family="table-column">
      <style:table-column-properties style:column-width="3.5cm"/>
    </style:style>
    <style:style style:name="ce1" style:family="table-cell" style:data-style-name="N104">
      <style:table-cell-properties fo:background-color="#E8F0FE" fo:border="0.5pt solid #333333"/>
      <style:text-properties fo:font-weight="bold" fo:color="#1A237E"/>
    </style:style>
  </office:automatic-styles>
  <office:body>
    <office:spreadsheet>
      <table:table table:name="جدول" table:style-name="ta1">
        <table:table-column table:style-name="co1" table:number-columns-repeated="3"/>
        <table:table-row>
          <table:table-cell office:value-type="string" table:number-columns-spanned="2">
            <text:p>ملخص المبيعات</text:p>
          </table:table-cell>
          <table:covered-table-cell/>
          <table:table-cell office:value-type="string">
            <text:p><text:a xlink:href="https://example.org">رابط</text:a></text:p>
          </table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell office:value-type="float" office:value="120" table:style-name="ce1"><text:p>120</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="80" table:style-name="ce1"><text:p>80</text:p></table:table-cell>
          <table:table-cell office:value-type="float" office:value="200" table:formula="of:=SUM([.A2:.B2])"><text:p>200</text:p></table:table-cell>
        </table:table-row>
        <table:table-row table:number-rows-repeated="1000000">
          <table:table-cell table:number-columns-repeated="16"/>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"##;

    let settings = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-settings
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0">
  <office:settings>
    <config:config-item-map-entry config:name="جدول">
      <config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item>
      <config:config-item config:name="VerticalSplitPosition" config:type="int">1</config:config-item>
    </config:config-item-map-entry>
  </office:settings>
</office:document-settings>"#;

    let bytes = build_ods(content, Some(settings));
    let mut wb = parse_bytes(&bytes, Some("report.ods"), &SecurityLimits::default()).unwrap();
    assert_eq!(wb.source_format, SourceFormat::Ods);
    let sh = &wb.sheets[0];
    assert!(sh.right_to_left);
    assert_eq!(sh.freeze_panes.frozen_rows, 1);
    assert_eq!(sh.merged_cells.len(), 1);
    assert_eq!(sh.merged_cells[0].end_col, 1);
    assert!(sh.get_cell(0, 2).unwrap().hyperlink.is_some());

    // Formula cached value = 200; verify recalculation reproduces 200
    let cached = wb.sheets[0].get_cell(1, 2).unwrap().value.clone();
    assert_eq!(cached, CellValue::Number(200.0));
    wb.sheets[0].get_cell_mut(1, 2).unwrap().value = CellValue::Empty;
    recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    assert_eq!(wb.sheets[0].get_cell(1, 2).unwrap().value, cached);
}
