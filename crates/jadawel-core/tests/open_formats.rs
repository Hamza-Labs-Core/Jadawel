// SPDX-License-Identifier: MPL-2.0
//! Regression and round-trip tests for OpenDocument (`.ods`, `.ots`, `.fods`),
//! delimited text (`.csv`, `.tsv`), GFM Markdown tables (`.md`), Power Query
//! ingestion, security limits, and privacy-redacted structured tracing.

use std::io::{Cursor, Read};

use jadawel_core::edit::{queries::Import, queries::Transform, BorderPatch, StylePatch};
use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::model::{
    BorderEdge, BorderLineStyle, CellValue, Color, DrawingAnchor, HorizontalAlign,
    ImagePlaceholder, MergedRange,
};
use jadawel_core::picture::Picture;
use jadawel_core::write::{write_delimited, CsvExportOptions};
use jadawel_core::{
    parse_bytes, write_fods, write_markdown, write_ods, write_ots, EditSession, ExcelKind,
    JadawelError, MarkdownExportOptions, SecurityLimits, SourceFormat,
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

// The browser build cannot protect sheets.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_open_document_only_loses_what_the_writer_leaves_out() {
    use jadawel_core::edit::SheetPermission as P;
    use jadawel_core::losses::{ods_omissions, LossKind as K};
    let none: [K; 0] = [];
    let mut s = build_rich_odf_session();
    s.set_name(None, None, "Total", "'الميزانية'!$B$4", "")
        .unwrap();
    let usual = [
        P::SelectLockedCells,
        P::SelectUnlockedCells,
        P::Objects,
        P::Scenarios,
    ];
    s.protect_sheet(1, &usual, "").unwrap();
    assert_eq!(ods_omissions(s.workbook()), none);
    for bytes in [
        write_ods(s.workbook()).unwrap(),
        write_fods(s.workbook()).unwrap(),
    ] {
        let again = parse_bytes(&bytes, None, &SecurityLimits::default()).unwrap();
        assert_rich_odf_roundtrip(&again, again.source_format);
        assert!(again.sheets[1].protected);
        assert_eq!(again.defined_names.len(), 1);
        assert_eq!(ods_omissions(&again), none);
    }

    // Each of these is gone from the file.
    let lost = |change: &dyn Fn(&mut EditSession)| {
        let mut s = build_rich_odf_session();
        change(&mut s);
        ods_omissions(s.workbook())
    };
    let color = Some(Color::rgb(200, 0, 0));
    assert_eq!(
        lost(&|s| s.set_tab_color(0, color).unwrap()),
        [K::TabColours]
    );
    assert_eq!(lost(&|s| s.protect_structure("").unwrap()), none);
    assert_eq!(
        lost(&|s| s.protect_structure("secret").unwrap()),
        [K::WorkbookProtection]
    );
    assert_eq!(
        lost(&|s| s.set_name(None, None, "Vat", "15%", "a note").unwrap()),
        [K::Names]
    );
    let unlocked = StylePatch {
        unlocked: Some(true),
        ..Default::default()
    };
    // Locks mean something once the sheet is protected.
    assert_eq!(
        lost(&|s| s.set_range_style(0, 1, 1, 1, 1, &unlocked).unwrap()),
        none
    );
    assert_eq!(
        lost(&|s| {
            s.set_range_style(0, 1, 1, 1, 1, &unlocked).unwrap();
            s.protect_sheet(0, &[], "").unwrap();
        }),
        none
    );
}

/// What is under merged cells has no place in an OpenDocument file from here.
#[test]
fn what_merged_cells_cover_is_named_before_an_open_document_loses_it() {
    use jadawel_core::losses::{ods_gaps, ods_omissions, LossKind as K, OdsGaps};
    // The change comes first: merged cells take no input where they cover others.
    let lost = |change: &dyn Fn(&mut EditSession)| {
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, 0, "Title").unwrap();
        change(&mut s);
        s.merge_cells(0, 0, 0, 1, 2).unwrap();
        (ods_omissions(s.workbook()), ods_gaps(s.workbook()))
    };
    let bold = StylePatch {
        bold: Some(true),
        ..Default::default()
    };
    let formats = OdsGaps {
        formats: true,
        ..Default::default()
    };
    let nothing = (Vec::new(), OdsGaps::default());
    assert_eq!(lost(&|_| {}), nothing);
    assert_eq!(
        lost(&|s| s.set_range_style(0, 0, 0, 1, 2, &bold).unwrap()),
        nothing
    );
    // Beside the merged cells, and under their note.
    assert_eq!(
        lost(&|s| {
            s.set_cell_input(0, 0, 3, "4").unwrap();
            s.set_comment(0, 0, 0, Some("seen")).unwrap();
        }),
        nothing
    );
    assert_eq!(
        lost(&|s| s.set_range_style(0, 1, 1, 1, 1, &bold).unwrap()),
        (Vec::new(), formats)
    );
    let edge = BorderPatch::all(BorderEdge {
        style: BorderLineStyle::Thin,
        color: None,
    });
    assert_eq!(
        lost(&|s| {
            s.set_range_borders(0, MergedRange::clamped(1, 2, 1, 2), &edge)
                .unwrap();
        }),
        (Vec::new(), formats)
    );
    assert_eq!(
        lost(&|s| s.set_comment(0, 1, 1, Some("hidden")).unwrap()),
        (vec![K::Comments], OdsGaps::default())
    );
    for input in ["7", "=1+1"] {
        let (kinds, gaps) = lost(&|s| s.set_cell_input(0, 0, 1, input).map(drop).unwrap());
        assert!(kinds.is_empty(), "{input}");
        assert_ne!(gaps, OdsGaps::default(), "{input}");
    }
    let link = |s: &mut EditSession| {
        s.set_hyperlink(0, 1, 0, Some("https://example.org"), "")
            .unwrap();
    };
    assert_eq!(lost(&link).0, [K::Links]);

    // A picture is in the first cell that it touches.
    for (col, expected) in [(0, false), (1, true), (3, false)] {
        let mut s = EditSession::new_blank(false);
        s.merge_cells(0, 0, 0, 1, 2).unwrap();
        let mut wb = s.workbook().clone();
        wb.sheets[0].images.push(ImagePlaceholder {
            anchor: DrawingAnchor {
                from_col: col,
                to_row: 4,
                to_col: 6,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(ods_gaps(&wb).charts, expected, "{col}");
    }

    // The writer stops after this many rows, and nobody looks at the empty ones.
    let mut s = EditSession::new_blank(false);
    s.merge_cells(0, 0, 0, 100_000, 0).unwrap();
    assert!(!ods_gaps(s.workbook()).layout);
    s.merge_cells(0, 0, 1, 1, 1).unwrap();
    assert!(ods_gaps(s.workbook()).layout);
}

/// How a sheet is printed is not in an OpenDocument file from here.
#[test]
fn the_page_setup_is_named_before_an_open_document_loses_it() {
    use jadawel_core::losses::{ods_gaps, ods_omissions, OdsGaps};
    use jadawel_core::page_setup::PageSettings;
    type Change = fn(&mut PageSettings);
    let changes: [(&str, bool, Change); 9] = [
        ("nothing", false, |_| {}),
        ("a print area", true, |page| page.area = "A1:B3".into()),
        ("rows on every page", true, |page| page.rows = "1:1".into()),
        ("columns on every page", true, |page| {
            page.columns = "A:A".into()
        }),
        ("landscape", true, |page| page.landscape = true),
        ("a margin", true, |page| page.margins[3] = 1.),
        ("a header", true, |page| page.texts[0] = "&CTitle".into()),
        ("a break", true, |page| page.row_breaks = vec![3]),
        ("Arabic page numbers", true, |page| page.eastern = true),
    ];
    for (what, page_setup, change) in changes {
        let mut s = build_rich_odf_session();
        assert_eq!(ods_gaps(s.workbook()), OdsGaps::default());
        let mut page = s.workbook().sheets[0].page_settings();
        change(&mut page);
        s.set_page_settings(0, &page).unwrap();
        let expected = OdsGaps {
            page_setup,
            ..Default::default()
        };
        assert_eq!(ods_gaps(s.workbook()), expected, "{what}");
        assert!(ods_omissions(s.workbook()).is_empty(), "{what}");
    }
}

/// The password of an OpenDocument file goes back into it, although nobody can check it here.
#[test]
fn the_protection_of_an_open_document_goes_back_into_it() {
    use jadawel_core::losses::{ods_gaps, ods_omissions};
    let opened = |book: &str, sheet: &str| {
        let xml = format!(
            r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet {book}><table:table table:name="One" {sheet}><table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document>"#
        );
        parse_bytes(
            xml.as_bytes(),
            Some("locked.fods"),
            &SecurityLimits::default(),
        )
        .unwrap()
    };
    let again = |s: &EditSession| {
        [
            write_ods(s.workbook()).unwrap(),
            write_fods(s.workbook()).unwrap(),
        ]
        .map(|bytes| EditSession::open(&bytes, None, &SecurityLimits::default()).unwrap())
    };
    let key = r#"table:protection-key="c2VjcmV0""#;
    let how = r#"table:protection-key-digest-algorithm="http://www.w3.org/2000/09/xmldsig#sha256""#;
    let locked = r#"table:protected="true""#;
    // Whether the sheet is protected, and whether that can be taken away without a password.
    for (sheet, protected, free) in [
        (String::new(), false, true),
        (locked.to_owned(), true, true),
        (format!(r#"{locked} table:protection-key="""#), true, true),
        (key.to_owned(), false, true),
        (format!("{locked} {key}"), true, false),
        (format!("{locked} {key} {how}"), true, false),
    ] {
        let mut s = EditSession::from_workbook(opened("", &sheet));
        assert_eq!(s.workbook().sheets[0].protected, protected, "{sheet}");
        assert!(!ods_gaps(s.workbook()).protection, "{sheet}");
        assert!(ods_omissions(s.workbook()).is_empty(), "{sheet}");
        let flat = String::from_utf8(write_fods(s.workbook()).unwrap()).unwrap();
        assert_eq!(flat.contains(key), !free, "{sheet}");
        assert_eq!(flat.contains(how), sheet.contains(how), "{sheet}");
        for mut s in again(&s) {
            assert_eq!(s.workbook().sheets[0].protected, protected, "{sheet}");
            assert_eq!(s.unprotect_sheet(0, "").is_ok(), free, "{sheet}");
        }
        // Not even with the password, because nobody can say whether it is the right one.
        assert_eq!(s.unprotect_sheet(0, "secret").is_ok(), free, "{sheet}");
        assert!(s.workbook().sheets[0].protected != free);
        let flat = String::from_utf8(write_fods(s.workbook()).unwrap()).unwrap();
        assert_eq!(flat.contains(locked), !free, "{sheet}");
    }
    for (value, locked) in [("true", true), ("1", true), ("false", false)] {
        let s = EditSession::from_workbook(opened(
            &format!(r#"table:structure-protected="{value}""#),
            "",
        ));
        assert!(ods_omissions(s.workbook()).is_empty(), "{value}");
        for s in again(&s) {
            assert_eq!(s.structure_protected(), locked, "{value}");
        }
    }
    let book = format!(r#"table:structure-protected="true" {key} {how}"#);
    let s = EditSession::from_workbook(opened(&book, ""));
    assert!(ods_omissions(s.workbook()).is_empty());
    for mut s in again(&s) {
        assert!(s.structure_protected());
        assert!(s.unprotect_structure("").is_err());
        assert!(s.add_sheet("Two", false).is_err());
        let flat = String::from_utf8(write_fods(s.workbook()).unwrap()).unwrap();
        assert!(flat.contains(key) && flat.contains(how));
    }
    // Without a password it can be taken away.
    let mut s = EditSession::from_workbook(opened(r#"table:structure-protected="true""#, ""));
    assert!(s.add_sheet("Two", false).is_err());
    s.unprotect_structure("").unwrap();
    s.add_sheet("Two", false).unwrap();
}

/// Excel cannot check the password of an open document, so an Excel file is without it.
#[test]
fn a_sheet_password_that_excel_cannot_have_is_named() {
    use jadawel_core::losses::{losses_on_save_as, LossKind};
    let table = |name: &str, more: &str| {
        format!(
            r#"<table:table table:name="{name}" {more}><table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row></table:table>"#
        )
    };
    let key = r#"table:protection-key="c2VjcmV0""#;
    let locked = r#"table:protected="true""#;
    let sheets = [
        table("Open", ""),
        table("Free", locked),
        table("Closed", &format!("{locked} {key}")),
        // A key says nothing about a sheet that is not protected.
        table("Unused", key),
    ]
    .concat();
    let xml = format!(
        r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet>{sheets}</office:spreadsheet></office:body></office:document>"#
    );
    let limits = SecurityLimits::default();
    let mut s = EditSession::open(xml.as_bytes(), Some("locked.fods"), &limits).unwrap();
    let named = |s: &EditSession| {
        let losses = losses_on_save_as(s.workbook(), ExcelKind::Xlsx);
        let mut losses = losses.into_iter();
        let loss = losses.find(|loss| loss.kind == LossKind::SheetPassword);
        loss.map(|loss| loss.sheets)
    };
    assert_eq!(named(&s), Some(vec![2]));
    // The Excel file has the protection, and nothing is left to lose in it.
    let excel = jadawel_core::write_xlsx(s.workbook()).unwrap();
    let excel = EditSession::open(&excel, Some("a.xlsx"), &limits).unwrap();
    let protected = |s: &EditSession| -> Vec<bool> {
        let sheets = s.workbook().sheets.iter();
        sheets.map(|sheet| sheet.protected).collect()
    };
    assert_eq!(protected(&excel), [false, true, true, false]);
    assert_eq!(named(&excel), None);
    // Without the sheet there is nothing to name.
    s.delete_sheet(2).unwrap();
    assert_eq!(named(&s), None);
}

/// `hidden-and-protected` also hides the values of cells, which `formula-hidden` does not.
#[test]
fn hidden_formulas_are_not_hidden_cells() {
    use jadawel_core::losses::{ods_omissions, LossKind};
    let limits = SecurityLimits::default();
    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "=1+1").unwrap();
    let patch = StylePatch {
        hidden_formula: Some(true),
        ..Default::default()
    };
    s.set_range_style(0, 0, 0, 0, 0, &patch).unwrap();
    let flat = String::from_utf8(write_fods(s.workbook()).unwrap()).unwrap();
    assert!(flat.contains(r#"style:cell-protect="protected formula-hidden""#));
    assert!(!flat.contains("hidden-and-protected"));
    for (words, unlocked, hidden_formula, is_lost) in [
        ("protected formula-hidden", false, true, false),
        ("  formula-hidden \n protected ", false, true, false),
        ("formula-hidden", true, true, false),
        ("protected", false, false, false),
        ("none", true, false, false),
        ("hidden-and-protected", false, true, true),
    ] {
        let xml = flat.replace("protected formula-hidden", words);
        let s = EditSession::open(xml.as_bytes(), Some("a.fods"), &limits).unwrap();
        let book = s.workbook();
        let style = book.style(book.sheets[0].get_cell(0, 0).unwrap().style_id);
        let found = (style.unlocked, style.hidden_formula);
        assert_eq!(found, (unlocked, hidden_formula), "{words:?}");
        let losses = ods_omissions(book);
        let has_loss = losses.contains(&LossKind::CellProtection);
        assert_eq!(has_loss, is_lost, "{words:?}");
    }
    // The rows of a large file are read a few at a time.
    let long = "x".repeat(30_000);
    let row = |more: &str| {
        format!(
            r#"<table:table-row><table:table-cell {more} office:value-type="string"><text:p>{long}</text:p></table:table-cell></table:table-row>"#
        )
    };
    let large = |last: &str| {
        let rows = row("").repeat(150) + &row(last);
        format!(
            r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:automatic-styles><style:style style:name="ce1" style:family="table-cell"><style:table-cell-properties style:cell-protect="hidden-and-protected"/></style:style></office:automatic-styles><office:body><office:spreadsheet><table:table table:name="One">{rows}</table:table></office:spreadsheet></office:body></office:document>"#
        )
    };
    for (last, is_lost) in [("", false), (r#"table:style-name="ce1""#, true)] {
        let s = EditSession::open(large(last).as_bytes(), Some("a.fods"), &limits).unwrap();
        let losses = ods_omissions(s.workbook());
        let has_loss = losses.contains(&LossKind::CellProtection);
        assert_eq!(has_loss, is_lost, "{last}");
    }
}

/// What is allowed on a protected sheet, and which of its cells are open.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_open_document_keeps_what_a_protected_sheet_allows() {
    use jadawel_core::edit::SheetPermission as P;
    use jadawel_core::losses::{ods_gaps, ods_omissions};
    let usual = vec![
        P::SelectLockedCells,
        P::SelectUnlockedCells,
        P::Objects,
        P::Scenarios,
    ];
    let mut choices = vec![usual.clone(), Vec::new(), P::ALL.to_vec()];
    for one in P::ALL {
        choices.push(vec![one]);
        choices.push(P::ALL.into_iter().filter(|&other| other != one).collect());
    }
    for allowed in choices {
        let mut s = EditSession::new_blank(false);
        for (col, unlocked, hidden_formula) in [
            (0, true, false),
            (1, false, true),
            (2, true, true),
            (3, false, false),
        ] {
            s.set_cell_input(0, 0, col, "=1+1").unwrap();
            let patch = StylePatch {
                unlocked: Some(unlocked),
                hidden_formula: Some(hidden_formula),
                ..Default::default()
            };
            s.set_range_style(0, 0, col, 0, col, &patch).unwrap();
        }
        s.protect_sheet(0, &allowed, "").unwrap();
        assert!(!ods_gaps(s.workbook()).protection, "{allowed:?}");
        assert!(ods_omissions(s.workbook()).is_empty(), "{allowed:?}");
        let flat = write_fods(s.workbook()).unwrap();
        let has_exceptions = String::from_utf8_lossy(&flat).contains("table-protection");
        assert_eq!(has_exceptions, allowed != usual, "{allowed:?}");
        for bytes in [write_ods(s.workbook()).unwrap(), flat] {
            let mut read = EditSession::open(&bytes, None, &SecurityLimits::default()).unwrap();
            let book = read.workbook();
            for action in P::ALL {
                let is_allowed = book.sheets[0].allows(action);
                assert_eq!(is_allowed, allowed.contains(&action), "{action:?}");
            }
            let locks = [0, 1, 2, 3].map(|col| {
                let style = book.style(book.sheets[0].get_cell(0, col).unwrap().style_id);
                (style.unlocked, style.hidden_formula)
            });
            let expected = [(true, false), (false, true), (true, true), (false, false)];
            assert_eq!(locks, expected);
            // The same in an Excel file, and without a password it can be taken away.
            let excel = parse_bytes(
                &jadawel_core::write_xlsx(book).unwrap(),
                Some("a.xlsx"),
                &SecurityLimits::default(),
            )
            .unwrap();
            assert!(P::ALL
                .into_iter()
                .all(|p| excel.sheets[0].allows(p) == allowed.contains(&p)));
            read.unprotect_sheet(0, "").unwrap();
        }
    }
    // The password of an Excel file cannot be written.
    let mut s = EditSession::new_blank(false);
    s.protect_sheet(0, &usual, "secret").unwrap();
    assert!(ods_gaps(s.workbook()).protection);
}

/// What LibreOffice writes for a sheet where only some actions are allowed.
#[test]
fn exceptions_of_other_programs_are_read() {
    use jadawel_core::edit::SheetPermission as P;
    let xml = r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet"><office:body><office:spreadsheet><table:table table:name="One" table:protected="true"><loext:table-protection loext:select-unprotected-cells="true" loext:insert-rows="true"/><table:table-row><table:table-cell/></table:table-row></table:table></office:spreadsheet></office:body></office:document>"#;
    let limits = SecurityLimits::default();
    let wb = parse_bytes(xml.as_bytes(), Some("a.fods"), &limits).unwrap();
    let allowed: Vec<_> = P::ALL
        .into_iter()
        .filter(|&action| wb.sheets[0].allows(action))
        .collect();
    let expected = [
        P::SelectUnlockedCells,
        P::InsertRows,
        P::Objects,
        P::Scenarios,
    ];
    assert_eq!(allowed, expected);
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

#[test]
fn xml_attribute_and_namespace_bombs_are_rejected_while_large_formulas_and_base64_pass() {
    let limits = SecurityLimits::default();

    // 1. A single start/empty tag with 5,000 attributes must be rejected with SecurityLimit
    //    before roxmltree's quadratic attribute deduplication runs.
    let mut many_attrs = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
 office:mimetype="application/vnd.oasis.opendocument.spreadsheet">
<office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell"#,
    );
    for i in 0..5_000 {
        many_attrs.push_str(&format!(r#" a{i}="1""#));
    }
    many_attrs.push_str(
        "/></table:table-row></table:table></office:spreadsheet></office:body></office:document>",
    );
    let err = parse_bytes(many_attrs.as_bytes(), Some("attrs.fods"), &limits).unwrap_err();
    assert!(
        matches!(err, JadawelError::SecurityLimit(_)),
        "expected SecurityLimit for 5,000-attribute tag, got {err:?}"
    );

    // 2. More than 64 active xmlns prefix declarations must be rejected with SecurityLimit.
    let mut many_ns = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0""#,
    );
    for i in 0..70 {
        many_ns.push_str(&format!(r#" xmlns:n{i}="urn:example:ns:{i}""#));
    }
    many_ns.push_str(
        r#" office:mimetype="application/vnd.oasis.opendocument.spreadsheet">
<office:body><office:spreadsheet><table:table table:name="S"><table:table-row><table:table-cell/></table:table-row></table:table></office:spreadsheet></office:body></office:document>"#,
    );
    let err = parse_bytes(many_ns.as_bytes(), Some("ns.fods"), &limits).unwrap_err();
    assert!(
        matches!(err, JadawelError::SecurityLimit(_)),
        "expected SecurityLimit for >64 active xmlns declarations, got {err:?}"
    );

    // 3. Quoted formula values with thousands of `=` characters, XML comments with fake
    //    attributes, CDATA sections, and large base64 `<office:binary-data>` text must NOT
    //    be miscounted as attributes and must parse cleanly.
    let many_equals = "=".repeat(5_000);
    let fake_comment_attrs = " a=\"1\"".repeat(5_000);
    let b64_payload = format!("{}AA==", "AAAA".repeat(2_000));
    let benign_fods = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!--{fake_comment_attrs}-->
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
 xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
 xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
 xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
 xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"
 office:mimetype="application/vnd.oasis.opendocument.spreadsheet">
<office:body><office:spreadsheet><table:table table:name="Safe"><table:table-row>
<table:table-cell office:value-type="string" table:formula="of:=&quot;{many_equals}&quot;"><text:p><![CDATA[<fake a="1" b="2" c="3"/>]]></text:p>
<draw:frame draw:name="Blob" svg:width="1cm" svg:height="1cm"><draw:image draw:mime-type="image/png"><office:binary-data>{b64_payload}</office:binary-data></draw:image></draw:frame>
</table:table-cell>
</table:table-row></table:table></office:spreadsheet></office:body></office:document>"#
    );
    let wb = parse_bytes(benign_fods.as_bytes(), Some("safe.fods"), &limits).unwrap();
    assert_eq!(wb.source_format, SourceFormat::Fods);
    assert_eq!(wb.sheets.len(), 1);
    assert!(wb.sheets[0]
        .get_cell(0, 0)
        .unwrap()
        .formula
        .as_deref()
        .is_some_and(|f| f.contains(&many_equals)));
}

#[test]
fn fods_embedded_binary_data_images_roundtrip_and_respect_drawing_limit() {
    // Minimal valid 1x1 RGBA PNG (67 bytes).
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let mut s = EditSession::new_blank(false);
    s.set_cell_input(0, 0, 0, "Report").unwrap();
    let mut wb = s.workbook().clone();
    wb.sheets[0].images.push(ImagePlaceholder {
        name: "Logo".into(),
        description: Some("Company logo".into()),
        anchor: DrawingAnchor {
            from_row: 1,
            from_col: 1,
            to_row: 4,
            to_col: 3,
            width_px: Some(96.0),
            height_px: Some(48.0),
            ..Default::default()
        },
        picture: Some(Picture::new(std::sync::Arc::from(TINY_PNG))),
        ..Default::default()
    });

    // Write FODS and verify inline `<office:binary-data>` is emitted.
    let fods_bytes = write_fods(&wb).unwrap();
    let fods_xml = std::str::from_utf8(&fods_bytes).unwrap();
    assert!(
        fods_xml.contains("<office:binary-data>") && fods_xml.contains("image/png"),
        "expected inline base64 PNG in FODS output"
    );

    // Round-trip FODS -> Workbook -> FODS and FODS -> ODS.
    let limits = SecurityLimits::default();
    let parsed = parse_bytes(&fods_bytes, Some("with-image.fods"), &limits).unwrap();
    assert_eq!(parsed.source_format, SourceFormat::Fods);
    assert_eq!(parsed.sheets[0].images.len(), 1);
    let img = &parsed.sheets[0].images[0];
    assert_eq!(img.name, "Logo");
    assert_eq!(img.description.as_deref(), Some("Company logo"));
    assert_eq!(
        img.picture
            .as_ref()
            .expect("decoded embedded PNG")
            .bytes
            .as_ref(),
        TINY_PNG
    );

    // Second FODS round-trip preserves the picture.
    let fods_bytes_2 = write_fods(&parsed).unwrap();
    let parsed_2 = parse_bytes(&fods_bytes_2, Some("with-image-2.fods"), &limits).unwrap();
    assert_eq!(
        parsed_2.sheets[0].images[0]
            .picture
            .as_ref()
            .expect("second round-trip PNG")
            .bytes
            .as_ref(),
        TINY_PNG
    );

    // FODS -> ODS package conversion also carries the embedded PNG cleanly.
    let ods_bytes = write_ods(&parsed).unwrap();
    let parsed_ods = parse_bytes(&ods_bytes, Some("converted.ods"), &limits).unwrap();
    assert_eq!(
        parsed_ods.sheets[0].images[0]
            .picture
            .as_ref()
            .expect("converted ODS PNG")
            .bytes
            .as_ref(),
        TINY_PNG
    );

    // Tight `max_drawing_bytes` skips decoding the oversized embedded image safely
    // while still opening the sheet's cells and recording lost drawings.
    let tight = SecurityLimits {
        max_drawing_bytes: 16,
        ..Default::default()
    };
    let bounded = parse_bytes(&fods_bytes, Some("bounded.fods"), &tight).unwrap();
    assert_eq!(
        bounded.sheets[0].get_cell(0, 0).unwrap().value,
        CellValue::text("Report")
    );
    assert!(bounded.sheets[0].loses_drawings());
    assert!(bounded.sheets[0].images.iter().all(|i| i.picture.is_none()));
}
