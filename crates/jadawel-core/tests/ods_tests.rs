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

#[test]
fn save_edited_ods_keeps_package_values_openformula_and_direction() {
    use std::io::{Cursor, Read};
    let original = build_ods(
        r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:style="s">
    <style:style style:family="table" style:name="rtl"><style:table-properties style:writing-mode="rl-tb"/></style:style>
    <table:table table:name="Data" table:style-name="rtl"><table:table-row>
    <table:table-cell office:value-type="float" office:value="1"/>
    <table:table-cell office:value-type="date" office:date-value="2025-05-06"/>
    <table:table-cell office:value-type="string" office:string-value="  two &amp; three"/>
    <table:table-cell table:formula="of:=SUM([.A1:.A1];2)" office:value-type="float" office:value="5"/>
    </table:table-row></table:table></office:document-content>"#,
        None,
    );
    let mut source = ZipWriter::new_append(Cursor::new(original)).unwrap();
    source
        .start_file("Extras/data.bin", SimpleFileOptions::default())
        .unwrap();
    source.write_all(b"\x00extra").unwrap();
    let mut wb = parse_bytes(
        &source.finish().unwrap().into_inner(),
        None,
        &SecurityLimits::default(),
    )
    .unwrap();
    wb.sheets[0].get_cell_mut(0, 0).unwrap().value = CellValue::Number(3.0);
    let bytes = jadawel_core::write_ods(&wb).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let first = zip.by_index(0).unwrap();
    assert_eq!(first.name().unwrap(), "mimetype");
    assert_eq!(first.compression(), zip::CompressionMethod::Stored);
    drop(first);
    let mut extra = Vec::new();
    zip.by_name("Extras/data.bin")
        .unwrap()
        .read_to_end(&mut extra)
        .unwrap();
    assert_eq!(extra, b"\x00extra");
    for part in [
        "META-INF/manifest.xml",
        "styles.xml",
        "meta.xml",
        "content.xml",
    ] {
        let mut xml = String::new();
        zip.by_name(part).unwrap().read_to_string(&mut xml).unwrap();
        roxmltree::Document::parse(&xml).unwrap();
        if part == "META-INF/manifest.xml" {
            assert!(xml.contains("Extras/data.bin"));
        }
        if part == "content.xml" {
            assert!(xml.contains("of:=SUM([.A1:.A1];2)"));
            assert!(xml.contains("2025-05-06"));
            assert!(xml.contains("style:writing-mode=\"rl-tb\""));
        }
    }
    let saved = parse_bytes(&bytes, None, &SecurityLimits::default()).unwrap();
    assert!(saved.sheets[0].right_to_left);
    for col in 0..4 {
        let a = wb.sheets[0].get_cell(0, col).unwrap();
        let b = saved.sheets[0].get_cell(0, col).unwrap();
        assert_eq!(a.value, b.value);
        assert_eq!(a.formula, b.formula);
    }
}

#[test]
fn ods_names_use_their_own_base_cell_across_ods_and_xlsx() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2">
    <office:body><office:spreadsheet>
    <table:table table:name="Report">
      <table:table-row><table:table-cell/></table:table-row>
      <table:table-row><table:table-cell/><table:table-cell table:formula="of:=SUM(Pair)+LocalValue+AboveLeft" office:value-type="float" office:value="99"/></table:table-row>
      <table:named-expressions>
        <table:named-expression table:name="LocalValue" table:base-cell-address="$Report.$C$4" table:expression="of:=[$'My Data'.$B5]+[$'My Data'.D$1]"/>
      </table:named-expressions>
    </table:table>
    <table:table table:name="My Data">
      <table:table-row><table:table-cell office:value-type="float" office:value="1"/><table:table-cell/><table:table-cell office:value-type="float" office:value="2"/></table:table-row>
      <table:table-row><table:table-cell/></table:table-row>
      <table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="4"/><table:table-cell office:value-type="float" office:value="8"/><table:table-cell office:value-type="float" office:value="16"/></table:table-row>
    </table:table>
    <table:named-expressions>
      <table:named-range table:name="Pair" table:base-cell-address="$Report.$C$4" table:cell-range-address="$'My Data'.D5:$'My Data'.E5"/>
      <table:named-expression table:name="AboveLeft" table:base-cell-address="$'My Data'.$B$2" table:expression="of:=[.A1]"/>
    </table:named-expressions>
    </office:spreadsheet></office:body></office:document-content>"#;
    let original = build_ods(content, None);
    let book = parse_bytes(&original, None, &SecurityLimits::default()).unwrap();
    let ods = jadawel_core::write_ods(&book).unwrap();
    let xlsx = jadawel_core::write_xlsx(&book).unwrap();
    for file in [original, ods, xlsx] {
        let mut wb = parse_bytes(&file, None, &SecurityLimits::default()).unwrap();
        assert_eq!(wb.defined_names["Pair"], "'My Data'!B2:C2");
        assert_eq!(wb.defined_names["AboveLeft"], "'My Data'!XFD1048576");
        assert_eq!(
            wb.sheets[0].local_names()["LocalValue"],
            "'My Data'!$B2+'My Data'!B$1"
        );
        assert!(!wb.defined_names.contains_key("LocalValue"));
        recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
        // From B2 these are C3:D3, B3, C1 and A1 on My Data.
        assert_eq!(
            wb.sheets[0].get_cell(1, 1).unwrap().value,
            CellValue::Number(31.)
        );
    }
}
