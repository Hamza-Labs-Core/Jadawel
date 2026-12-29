// SPDX-License-Identifier: MPL-2.0
//! Regression and round-trip tests for OpenDocument (`.ods`, `.ots`, `.fods`),
//! delimited text (`.csv`, `.tsv`), GFM Markdown tables (`.md`), Power Query
//! ingestion, security limits, and privacy-redacted structured tracing.

use std::io::{Cursor, Read};

use jadawel_core::edit::{queries::Import, queries::Transform, BorderPatch, StylePatch};
use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::{
    BorderEdge, BorderLineStyle, CellValue, Color, HorizontalAlign, MergedRange,
};
use jadawel_core::write::{write_delimited, CsvExportOptions};
use jadawel_core::{
    parse_bytes, write_fods, write_markdown, write_ods, write_ots, EditSession,
    MarkdownExportOptions, SecurityLimits, SourceFormat,
};

fn build_rich_odf_session() -> EditSession {
    let mut s = EditSession::new_blank(true);
    s.rename_sheet(0, "الميزانية").unwrap();
    s.set_freeze_panes(0, 1, 1).unwrap();
    s.set_cell_input(0, 0, 0, "البند").unwrap();
    s.set_cell_input(0, 0, 1, "المبلغ").unwrap();
    s.set_cell_input(0, 0, 2, "النسبة").unwrap();
    s.set_cell_input(0, 0, 3, "التاريخ").unwrap();

    s.set_cell_input(0, 1, 0, "رواتب").unwrap();
    s.set_cell_input(0, 1, 1, "1500").unwrap();
    s.set_cell_input(0, 1, 2, "0.75").unwrap();
    s.set_cell_input(0, 1, 3, "2026-05-15").unwrap();

    s.set_cell_input(0, 2, 0, "إيجار").unwrap();
    s.set_cell_input(0, 2, 1, "500").unwrap();
    s.set_cell_input(0, 2, 2, "0.25").unwrap();
    s.set_cell_input(0, 2, 3, "2026-05-20").unwrap();

    s.set_cell_input(0, 3, 0, "الإجمالي").unwrap();
    s.set_cell_input(0, 3, 1, "=SUM(B2:B3)").unwrap();

    // Styling: bold, italic, fill, color, alignment, border, currency, percentage, date.
    s.set_range_style(
        0,
        0,
        0,
        0,
        3,
        &StylePatch {
            bold: Some(true),
            italic: Some(true),
            fill_color: Some(Some(Color::rgb(230, 240, 255))),
            text_color: Some(Some(Color::rgb(20, 40, 120))),
            horizontal_align: Some(HorizontalAlign::Center),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_range_borders(
        0,
        MergedRange::clamped(0, 0, 0, 3),
        &BorderPatch::all(BorderEdge {
            style: BorderLineStyle::Thin,
            color: Some(Color::rgb(51, 51, 51)),
        }),
    )
    .unwrap();
    s.set_range_style(
        0,
        1,
        1,
        3,
        1,
        &StylePatch {
            num_fmt_code: Some(Some("\"ر.س\"#,##0.00".into())),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_range_style(
        0,
        1,
        2,
        2,
        2,
        &StylePatch {
            num_fmt_code: Some(Some("0.00%".into())),
            ..Default::default()
        },
    )
    .unwrap();
    s.set_range_style(
        0,
        1,
        3,
        2,
        3,
        &StylePatch {
            bold: Some(true),
            num_fmt_code: Some(Some("yyyy-mm-dd".into())),
            ..Default::default()
        },
    )
    .unwrap();

    // Merged cells (horizontal and vertical).
    s.set_cell_input(0, 5, 0, "ملخص مدمج").unwrap();
    s.merge_cells(0, 5, 0, 5, 2).unwrap();
    s.set_cell_input(0, 5, 3, "بعد الدمج").unwrap();
    s.set_cell_input(0, 6, 0, "دمج عمودي").unwrap();
    s.merge_cells(0, 6, 0, 8, 0).unwrap();
    s.set_cell_input(0, 7, 1, "بجوار العمودي").unwrap();

    // Comments/annotations on text, number, and empty cells.
    s.set_comment(0, 0, 0, Some("ملاحظة العنوان\nسطر ثانٍ"))
        .unwrap();
    s.set_comment(0, 1, 1, Some("ملاحظة على رقم")).unwrap();
    s.set_comment(0, 4, 2, Some("ملاحظة على خلية فارغة"))
        .unwrap();

    // Column & row dimensions and manual hidden row/column.
    s.set_col_width(0, 0, 144.0).unwrap();
    s.set_row_height(0, 0, 36.0).unwrap();
    s.set_col_width(0, 4, 0.0).unwrap();
    s.set_row_height(0, 9, 0.0).unwrap();

    // Second sheet (LTR) with cross-sheet OpenFormula reference.
    let second = s.add_sheet("Summary", false).unwrap();
    s.set_cell_input(second, 0, 0, "Total").unwrap();
    s.set_cell_input(second, 0, 1, "='الميزانية'!B4*2").unwrap();
    s.set_freeze_panes(second, 2, 0).unwrap();

    s
}

fn assert_rich_odf_roundtrip(wb: &jadawel_core::Workbook, expected_format: SourceFormat) {
    assert_eq!(wb.source_format, expected_format);
    assert_eq!(wb.sheets.len(), 2);

    let sh0 = &wb.sheets[0];
    assert_eq!(sh0.name, "الميزانية");
    assert!(sh0.right_to_left);
    assert_eq!(sh0.freeze_panes.frozen_rows, 1);
    assert_eq!(sh0.freeze_panes.frozen_cols, 1);

    // Values & formulas.
    assert_eq!(sh0.get_cell(0, 0).unwrap().value, CellValue::text("البند"));
    assert_eq!(
        sh0.get_cell(3, 1).unwrap().formula.as_deref(),
        Some("SUM(B2:B3)")
    );
    assert_eq!(sh0.get_cell(3, 1).unwrap().value, CellValue::Number(2000.0));

    // Styles & number/date formats.
    let header_style = wb.style(sh0.get_cell(0, 0).unwrap().style_id);
    assert!(header_style.font.bold);
    assert!(header_style.font.italic);
    assert_eq!(
        header_style.fill.background,
        Some(Color::rgb(230, 240, 255))
    );
    assert_eq!(header_style.font.color, Some(Color::rgb(20, 40, 120)));
    assert_eq!(header_style.alignment.horizontal, HorizontalAlign::Center);
    assert_eq!(header_style.borders.top.style, BorderLineStyle::Thin);

    let currency_fmt = wb
        .format_code_for(sh0.get_cell(1, 1).unwrap().style_id)
        .unwrap_or_default();
    assert!(
        currency_fmt.contains("ر.س"),
        "expected currency format, got: {currency_fmt:?}"
    );
    let pct_fmt = wb
        .format_code_for(sh0.get_cell(1, 2).unwrap().style_id)
        .unwrap_or_default();
    assert!(
        pct_fmt.contains('%'),
        "expected percentage format, got: {pct_fmt:?}"
    );
    let date_cell = sh0.get_cell(1, 3).unwrap();
    assert!(wb.style(date_cell.style_id).font.bold);
    assert!(
        wb.format_code_for(date_cell.style_id)
            .is_some_and(jadawel_core::numfmt::is_calendar_date),
        "expected calendar date format on styled date cell"
    );

    // Merged cells and neighbor coordinates.
    assert_eq!(sh0.merged_cells.len(), 2);
    assert!(sh0
        .merged_cells
        .iter()
        .any(|m| { m.start_row == 5 && m.start_col == 0 && m.end_row == 5 && m.end_col == 2 }));
    assert!(sh0
        .merged_cells
        .iter()
        .any(|m| { m.start_row == 6 && m.start_col == 0 && m.end_row == 8 && m.end_col == 0 }));
    assert_eq!(
        sh0.get_cell(5, 3).unwrap().value,
        CellValue::text("بعد الدمج")
    );
    assert_eq!(
        sh0.get_cell(7, 1).unwrap().value,
        CellValue::text("بجوار العمودي")
    );

    // Comments/annotations.
    assert_eq!(
        sh0.comments.get(&(0, 0)).map(AsRef::as_ref),
        Some("ملاحظة العنوان\nسطر ثانٍ")
    );
    assert_eq!(
        sh0.comments.get(&(1, 1)).map(AsRef::as_ref),
        Some("ملاحظة على رقم")
    );
    assert_eq!(
        sh0.comments.get(&(4, 2)).map(AsRef::as_ref),
        Some("ملاحظة على خلية فارغة")
    );

    // Dimensions & manual hidden axes.
    let col0_w = sh0.columns.get(&0).and_then(|c| c.width_px).unwrap_or(0.0);
    assert!((col0_w - 144.0).abs() < 1.0, "col0 width={col0_w}");
    let row0_h = sh0.rows.get(&0).and_then(|r| r.height_px).unwrap_or(0.0);
    assert!((row0_h - 36.0).abs() < 1.0, "row0 height={row0_h}");
    assert!(sh0.is_col_hidden(4), "column E must stay hidden");
    assert!(sh0.is_row_hidden(9), "row 10 must stay hidden");

    // Second sheet & cross-sheet OpenFormula recalculation.
    let sh1 = &wb.sheets[1];
    assert_eq!(sh1.name, "Summary");
    assert!(!sh1.right_to_left);
    assert_eq!(sh1.freeze_panes.frozen_rows, 2);
    assert_eq!(sh1.freeze_panes.frozen_cols, 0);
    assert_eq!(sh1.get_cell(0, 1).unwrap().value, CellValue::Number(4000.0));
}

#[test]
fn ods_fods_and_ots_roundtrip_preserve_full_workbook_features() {
    let session = build_rich_odf_session();
    let limits = SecurityLimits::default();

    // 1. ODS
    let ods_bytes = write_ods(session.workbook()).unwrap();
    let mut ods_wb = parse_bytes(&ods_bytes, Some("budget.ods"), &limits).unwrap();
    assert_rich_odf_roundtrip(&ods_wb, SourceFormat::Ods);
    ods_wb.sheets[1].get_cell_mut(0, 1).unwrap().value = CellValue::Empty;
    recalculate_workbook(&mut ods_wb, &EvalLimits::default()).unwrap();
    assert_eq!(
        ods_wb.sheets[1].get_cell(0, 1).unwrap().value,
        CellValue::Number(4000.0)
    );

    // 2. Flat XML FODS (with and without filename hint)
    let fods_bytes = write_fods(session.workbook()).unwrap();
    let fods_xml = std::str::from_utf8(&fods_bytes).unwrap();
    assert!(fods_xml.contains("<office:document"));
    assert!(
        fods_xml.contains(r#"office:mimetype="application/vnd.oasis.opendocument.spreadsheet""#)
    );
    assert!(fods_xml.contains("of:=SUM("));
    assert!(fods_xml.contains(r#"style:writing-mode="rl-tb""#));

    for hint in [Some("budget.fods"), None] {
        let mut fods_wb = parse_bytes(&fods_bytes, hint, &limits).unwrap();
        assert_rich_odf_roundtrip(&fods_wb, SourceFormat::Fods);
        fods_wb.sheets[1].get_cell_mut(0, 1).unwrap().value = CellValue::Empty;
        recalculate_workbook(&mut fods_wb, &EvalLimits::default()).unwrap();
        assert_eq!(
            fods_wb.sheets[1].get_cell(0, 1).unwrap().value,
            CellValue::Number(4000.0)
        );
    }

    // 3. OTS template package (mimetype stored uncompressed as spreadsheet-template)
    let ots_bytes = write_ots(session.workbook()).unwrap();
    {
        let mut zip = zip::ZipArchive::new(Cursor::new(&ots_bytes)).unwrap();
        let mut first = zip.by_index(0).unwrap();
        assert_eq!(first.name().unwrap(), "mimetype");
        assert_eq!(first.compression(), zip::CompressionMethod::Stored);
        let mut mime = String::new();
        first.read_to_string(&mut mime).unwrap();
        assert_eq!(
            mime,
            "application/vnd.oasis.opendocument.spreadsheet-template"
        );
        drop(first);
        let mut manifest = String::new();
        zip.by_name("META-INF/manifest.xml")
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        assert!(manifest.contains("application/vnd.oasis.opendocument.spreadsheet-template"));
    }
    for hint in [Some("template.ots"), None] {
        let ots_wb = parse_bytes(&ots_bytes, hint, &limits).unwrap();
        assert_rich_odf_roundtrip(&ots_wb, SourceFormat::Ots);
    }
}

#[test]
fn fods_and_ots_enforce_security_limits_and_reject_invalid_inputs() {
    let limits = SecurityLimits::default();

    // DTD / entity expansion rejected in FODS.
    let dtd_fods = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE office:document [<!ENTITY lol "lol">]>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  office:mimetype="application/vnd.oasis.opendocument.spreadsheet">
  <office:body><office:spreadsheet/></office:body>
</office:document>"#;
    assert!(parse_bytes(dtd_fods, Some("evil.fods"), &limits).is_err());

    // Deep XML nesting rejected in FODS.
    let mut deep = String::from(
        r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet">"#,
    );
    for _ in 0..160 {
        deep.push_str("<a>");
    }
    for _ in 0..160 {
        deep.push_str("</a>");
    }
    deep.push_str("</office:document>");
    assert!(parse_bytes(deep.as_bytes(), Some("deep.fods"), &limits).is_err());

    // Non-spreadsheet Flat ODF (e.g. text document) rejected.
    let fodt = br#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  office:mimetype="application/vnd.oasis.opendocument.text">
  <office:body><office:text/></office:body>
</office:document>"#;
    assert!(parse_bytes(fodt, Some("doc.fods"), &limits).is_err());

    // Non-ZIP with .ots extension rejected cleanly.
    assert!(parse_bytes(b"not a zip", Some("broken.ots"), &limits).is_err());

    // Respects max_input_bytes on FODS.
    let tiny = SecurityLimits {
        max_input_bytes: 32,
        ..SecurityLimits::default()
    };
    let s = EditSession::new_blank(false);
    let fods = write_fods(s.workbook()).unwrap();
    assert!(parse_bytes(&fods, Some("small.fods"), &tiny).is_err());
}

#[test]
fn markdown_table_roundtrip_alignments_escaped_pipes_and_arabic_rtl() {
    let mut s = EditSession::new_blank(true);
    s.set_cell_input(0, 0, 0, "المنتج").unwrap();
    s.set_cell_input(0, 0, 1, "الحالة").unwrap();
    s.set_cell_input(0, 0, 2, "السعر").unwrap();

    s.set_cell_input(0, 1, 0, "شاي | نعناع").unwrap();
    s.set_cell_input(0, 1, 1, "متوفر").unwrap();
    s.set_cell_input(0, 1, 2, "25.5").unwrap();

    s.set_cell_input(0, 2, 0, "قهوة\nعربية").unwrap();
    s.set_cell_input(0, 2, 1, "قليل").unwrap();
    s.set_cell_input(0, 2, 2, "40").unwrap();

    // Explicit Center alignment on column 1; column 0 is text (Left), column 2 is numeric (Right).
    s.set_range_style(
        0,
        1,
        1,
        2,
        1,
        &StylePatch {
            horizontal_align: Some(HorizontalAlign::Center),
            ..Default::default()
        },
    )
    .unwrap();

    let md_bytes = write_markdown(s.workbook(), 0, MarkdownExportOptions::default()).unwrap();
    let md = std::str::from_utf8(&md_bytes).unwrap();
    let lines: Vec<&str> = md.lines().collect();
    assert_eq!(lines.len(), 4, "markdown:\n{md}");
    assert_eq!(lines[0], "| المنتج | الحالة | السعر |");
    assert_eq!(lines[1], "| :--- | :---: | ---: |");
    assert!(
        lines[2].contains(r"شاي \| نعناع"),
        "pipes must be escaped: {}",
        lines[2]
    );
    assert!(
        lines[3].contains("قهوة<br>عربية"),
        "newlines must become <br>: {}",
        lines[3]
    );

    // Re-import with `.md` hint and also with UTF-8 BOM.
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(&md_bytes);
    for (bytes, hint) in [(&md_bytes, Some("prices.md")), (&with_bom, None)] {
        let wb = parse_bytes(bytes, hint, &SecurityLimits::default()).unwrap();
        assert_eq!(wb.source_format, SourceFormat::Markdown);
        let sh = &wb.sheets[0];
        assert!(sh.right_to_left, "Arabic Markdown table must detect RTL");
        assert_eq!(
            sh.get_cell(1, 0).unwrap().value,
            CellValue::text("شاي | نعناع")
        );
        assert_eq!(
            sh.get_cell(2, 0).unwrap().value,
            CellValue::text("قهوة\nعربية")
        );
        assert_eq!(sh.get_cell(1, 2).unwrap().value, CellValue::Number(25.5));
        assert_eq!(
            wb.style(sh.get_cell(1, 0).unwrap().style_id)
                .alignment
                .horizontal,
            HorizontalAlign::Left
        );
        assert_eq!(
            wb.style(sh.get_cell(1, 1).unwrap().style_id)
                .alignment
                .horizontal,
            HorizontalAlign::Center
        );
        assert_eq!(
            wb.style(sh.get_cell(1, 2).unwrap().style_id)
                .alignment
                .horizontal,
            HorizontalAlign::Right
        );
    }

    // Non-table Markdown fails cleanly.
    assert!(parse_bytes(
        b"# Title\n\nJust a paragraph.\n",
        Some("notes.md"),
        &SecurityLimits::default()
    )
    .is_err());
}

#[test]
fn csv_and_tsv_roundtrip_preserve_utf8_bom_and_arabic_rtl() {
    let mut s = EditSession::new_blank(true);
    s.set_cell_input(0, 0, 0, "المدينة").unwrap();
    s.set_cell_input(0, 0, 1, "العدد").unwrap();
    s.set_cell_input(0, 1, 0, "الرياض, وسط").unwrap();
    s.set_cell_input(0, 1, 1, "120").unwrap();

    for (delimiter, ext, expected_fmt) in [
        (b',', "cities.csv", SourceFormat::Csv),
        (b'\t', "cities.tsv", SourceFormat::Tsv),
    ] {
        let bytes = write_delimited(
            s.workbook(),
            0,
            CsvExportOptions {
                delimiter,
                utf8_bom: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let wb = parse_bytes(&bytes, Some(ext), &SecurityLimits::default()).unwrap();
        assert_eq!(wb.source_format, expected_fmt);
        assert!(wb.sheets[0].right_to_left);
        assert_eq!(
            wb.sheets[0].get_cell(1, 0).unwrap().value,
            CellValue::text("الرياض, وسط")
        );
        assert_eq!(
            wb.sheets[0].get_cell(1, 1).unwrap().value,
            CellValue::Number(120.0)
        );
    }
}

#[test]
fn power_query_ingests_ods_fods_ots_tsv_csv_and_markdown_seamlessly() {
    let mut src = EditSession::new_blank(false);
    src.rename_sheet(0, "Sales").unwrap();
    src.set_cell_input(0, 0, 0, "Region").unwrap();
    src.set_cell_input(0, 0, 1, "Amount").unwrap();
    src.set_cell_input(0, 1, 0, "East").unwrap();
    src.set_cell_input(0, 1, 1, "100").unwrap();
    src.set_cell_input(0, 2, 0, "West").unwrap();
    src.set_cell_input(0, 2, 1, "250").unwrap();

    let sources = [
        ("sales.ods", write_ods(src.workbook()).unwrap(), "Sales"),
        ("sales.fods", write_fods(src.workbook()).unwrap(), "Sales"),
        ("sales.ots", write_ots(src.workbook()).unwrap(), "Sales"),
        (
            "sales.csv",
            write_delimited(src.workbook(), 0, CsvExportOptions::default()).unwrap(),
            "",
        ),
        (
            "sales.tsv",
            write_delimited(
                src.workbook(),
                0,
                CsvExportOptions {
                    delimiter: b'\t',
                    ..Default::default()
                },
            )
            .unwrap(),
            "",
        ),
        (
            "sales.md",
            write_markdown(src.workbook(), 0, MarkdownExportOptions::default()).unwrap(),
            "",
        ),
    ];

    for (name, bytes, selector) in sources {
        let mut import = Import::new(format!("C:/data/{name}"), selector.into(), false);
        import.append(name, &bytes).unwrap();
        let transformed = import
            .transform(vec![Transform::FilterRows {
                column: "Amount".into(),
                op: jadawel_core::edit::queries::Comparison::Greater,
                value: "150".into(),
            }])
            .unwrap();
        let mut dest = EditSession::new_blank(false);
        let sheet_idx = dest.import_data(transformed, false).unwrap();
        let sh = &dest.workbook().sheets[sheet_idx];
        assert_eq!(
            sh.get_cell(1, 0).unwrap().value,
            CellValue::text("West"),
            "source {name}"
        );
        assert_eq!(
            sh.get_cell(1, 1).unwrap().value,
            CellValue::Number(250.0),
            "source {name}"
        );
        assert!(sh.get_cell(2, 0).is_none(), "source {name}");
    }
}

#[cfg(all(feature = "logging", not(target_arch = "wasm32")))]
#[test]
fn open_format_tracing_is_structured_and_redacts_canaries() {
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let log = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer({
            let log = log.clone();
            move || log.clone()
        })
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let canary_sheet = "CanarySheetAlpha99";
    let canary_cell = "CanaryCellPayload77";
    let canary_path = "C:/CanaryDir88/canary_file_66";

    let mut s = EditSession::new_blank(false);
    s.rename_sheet(0, canary_sheet).unwrap();
    s.set_cell_input(0, 0, 0, "Header").unwrap();
    s.set_cell_input(0, 1, 0, canary_cell).unwrap();

    let limits = SecurityLimits::default();
    let ods = write_ods(s.workbook()).unwrap();
    let ots = write_ots(s.workbook()).unwrap();
    let fods = write_fods(s.workbook()).unwrap();
    let md = write_markdown(s.workbook(), 0, MarkdownExportOptions::default()).unwrap();
    let csv = write_delimited(s.workbook(), 0, CsvExportOptions::default()).unwrap();

    parse_bytes(&ods, Some(&format!("{canary_path}.ods")), &limits).unwrap();
    parse_bytes(&ots, Some(&format!("{canary_path}.ots")), &limits).unwrap();
    parse_bytes(&fods, Some(&format!("{canary_path}.fods")), &limits).unwrap();
    parse_bytes(&md, Some(&format!("{canary_path}.md")), &limits).unwrap();
    parse_bytes(&csv, Some(&format!("{canary_path}.csv")), &limits).unwrap();

    let captured = log.0.lock().unwrap();
    let text = String::from_utf8_lossy(&captured);
    assert!(
        !text.is_empty(),
        "expected structured tracing output for format operations"
    );
    assert!(
        text.contains("fods") && text.contains("md"),
        "expected structured format labels in tracing output: {text}"
    );
    for canary in [canary_sheet, canary_cell, "CanaryDir88", "canary_file_66"] {
        assert!(
            !text.contains(canary),
            "privacy canary {canary:?} leaked into tracing output: {text}"
        );
    }
}
