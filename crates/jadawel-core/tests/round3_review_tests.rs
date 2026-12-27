//! Regression tests for the thirteen findings of the third review round.
//! Every test here fails on the code it was written against (`0a45875`).
//! Neutral fixtures only.

use std::io::Write;
use std::sync::Arc;

use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::formula::{evaluate_formula_str, recalculate_workbook, EvalLimits};
use jadawel_core::layout::{DisplayCommand, GridLayout, Viewport, MAX_FRAME_CELLS};
use jadawel_core::model::{
    Cell, CellError, CellValue, FindMatcher, HorizontalAlign, MergedRange, Sheet, SourceFormat,
    Workbook, MIN_CELL_SIZE_PX,
};
use jadawel_core::numfmt::format_value;
use jadawel_core::text::MetricTextMeasurer;
use jadawel_core::{parse_bytes, SecurityLimits};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

fn zip_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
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

const WB_XML: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
const WB_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;

/// Builds a one-sheet XLSX whose `<worksheet>` element contains `inner`.
fn xlsx_with_sheet(inner: &str) -> Vec<u8> {
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{inner}</worksheet>"#
    );
    zip_entries(&[
        ("xl/workbook.xml", WB_XML.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

/// Builds an ODS whose single table contains `rows`. The cell style `ce1` has a fill.
fn ods_with_rows(rows: &str) -> Vec<u8> {
    let content = format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">
  <office:automatic-styles>
    <style:style style:name="ce1" style:family="table-cell">
      <style:table-cell-properties fo:background-color="#FFEE00"/>
    </style:style>
  </office:automatic-styles>
  <office:body>
    <office:spreadsheet>
      <table:table table:name="T">{rows}</table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"##
    );
    let mut cur = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cur);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zw.start_file("mimetype", opts).unwrap();
        zw.write_all(b"application/vnd.oasis.opendocument.spreadsheet")
            .unwrap();
        zw.start_file("content.xml", opts).unwrap();
        zw.write_all(content.as_bytes()).unwrap();
        zw.finish().unwrap();
    }
    cur.into_inner()
}

fn num(v: f64) -> Cell {
    Cell {
        value: CellValue::Number(v),
        ..Default::default()
    }
}

fn text(s: &str) -> Cell {
    Cell {
        value: CellValue::Text(Arc::from(s)),
        ..Default::default()
    }
}

fn formula(f: &str, cached: CellValue) -> Cell {
    Cell {
        value: cached,
        formula: Some(Arc::from(f)),
        ..Default::default()
    }
}

fn workbook_with(sheet: Sheet) -> Workbook {
    let mut wb = Workbook::new("example.test", SourceFormat::Xlsx);
    wb.sheets.push(sheet);
    wb
}

fn eval(wb: &Workbook, f: &str) -> CellValue {
    evaluate_formula_str(wb, 0, 50, 50, f, &EvalLimits::default())
}

fn eval_num(wb: &Workbook, f: &str) -> f64 {
    match eval(wb, f) {
        CellValue::Number(n) => n,
        other => panic!("{f} should be a number, got {other:?}"),
    }
}

fn plain(wb: &Workbook, row: u32, col: u32) -> String {
    wb.sheets[0]
        .get_cell(row, col)
        .unwrap_or_else(|| panic!("cell ({row},{col}) is missing"))
        .value
        .to_plain_string()
}

// ---------------------------------------------------------------------------------------
// Item 2 (core half): Find must not re-scan a shared megabyte string for every cell.
// ---------------------------------------------------------------------------------------

#[test]
fn item02_find_on_cells_sharing_one_huge_string_is_fast() {
    let big: Arc<str> = Arc::from("A".repeat(1 << 20));
    let mut sheet = Sheet::new("S");
    for r in 0..20_000u32 {
        sheet.set_cell(
            r,
            0,
            Cell {
                value: CellValue::Text(Arc::clone(&big)),
                ..Default::default()
            },
        );
    }
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];

    // Work is counted, not timed: 20,000 cells sharing one string cost one scan.
    let mut matcher = FindMatcher::new("no-such-text");
    let (hits, next) = sheet.find_cells_batch_with(&mut matcher, &wb, None, 100_000);
    assert!(hits.is_empty());
    assert!(next.is_none(), "one batch covers the whole sheet");
    assert_eq!(matcher.scans(), 1, "the shared string must be scanned once");
    let mut matcher = FindMatcher::new("aaa");
    let (hits, _) = sheet.find_cells_batch_with(&mut matcher, &wb, None, 100_000);
    assert_eq!(hits.len(), 20_000, "case-insensitive match in every cell");
    assert_eq!(matcher.scans(), 1);
}

// ---------------------------------------------------------------------------------------
// Item 3: one-pixel rows / columns.
// ---------------------------------------------------------------------------------------

#[test]
fn item03_tiny_xlsx_rows_and_columns_get_a_minimum_size() {
    let bytes = xlsx_with_sheet(
        r#"<cols><col min="1" max="16384" width="0.1" customWidth="1"/></cols><sheetData><row r="1" ht="0.75" customHeight="1"><c r="A1"><v>1</v></c></row><row r="2" ht="0.75" customHeight="1"><c r="A2"><v>2</v></c></row><row r="3" ht="0.75" customHeight="1"><c r="D3"><v>3</v></c></row></sheetData>"#,
    );
    let wb = parse_bytes(&bytes, Some("tiny.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    assert!(sheet.col_width_px(0) >= MIN_CELL_SIZE_PX);
    assert!(sheet.col_width_px(9_000) >= MIN_CELL_SIZE_PX);
    assert!(sheet.row_height_px(0) >= MIN_CELL_SIZE_PX);
    assert!(sheet.row_height_px(1) >= MIN_CELL_SIZE_PX);

    // The layout agrees: at the smallest zoom a frame cannot show more than
    // (width / 0.75) x (height / 0.75) cells.
    let layout = GridLayout::for_sheet(sheet);
    assert!(layout.col_offset(3) >= 3.0 * MIN_CELL_SIZE_PX as f64 - 0.01);
    assert!(layout.row_offset(2) >= 2.0 * MIN_CELL_SIZE_PX as f64 - 0.01);
}

#[test]
fn item03_a_frame_never_emits_more_than_the_cell_budget() {
    let mut sheet = Sheet::new("S");
    sheet.default_col_width_px = 1.0;
    sheet.default_row_height_px = 1.0;
    for r in 0..400u32 {
        for c in 0..800u32 {
            sheet.set_cell(r, c, num(1.0));
        }
    }
    assert!(
        sheet.col_width_px(0) >= MIN_CELL_SIZE_PX,
        "defaults are clamped too"
    );
    assert!(sheet.row_height_px(0) >= MIN_CELL_SIZE_PX);
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sheet);
    let vp = Viewport {
        zoom: 0.25,
        show_headers: false,
        selection: None,
        ..Default::default()
    };
    let dl = layout.build_display_list(&wb, sheet, &vp, &MetricTextMeasurer);
    let texts = dl
        .commands
        .iter()
        .filter(|c| matches!(c, DisplayCommand::DrawText { .. }))
        .count();
    assert!(texts > 0);
    assert!(
        texts <= MAX_FRAME_CELLS,
        "{texts} text commands exceed the per-frame budget"
    );
    assert!(
        dl.cells_truncated,
        "320,000 visible cells must hit the budget"
    );

    // A normal frame is not affected.
    let normal = layout.build_display_list(&wb, sheet, &Viewport::default(), &MetricTextMeasurer);
    assert!(!normal.cells_truncated);
}

// ---------------------------------------------------------------------------------------
// Item 4: ODS data loss.
// ---------------------------------------------------------------------------------------

#[test]
fn item04_ods_string_value_line_break_and_tab_are_kept() {
    let bytes = ods_with_rows(
        r#"<table:table-row>
<table:table-cell office:value-type="string" office:string-value="only attribute"/>
<table:table-cell office:value-type="string" office:string-value="real value"><text:p>shown</text:p></table:table-cell>
<table:table-cell office:value-type="string"><text:p>line1<text:line-break/>line2<text:tab/>end</text:p></table:table-cell>
</table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("a.ods"), &SecurityLimits::default()).unwrap();
    assert_eq!(plain(&wb, 0, 0), "only attribute");
    assert_eq!(plain(&wb, 0, 1), "real value");
    assert_eq!(plain(&wb, 0, 2), "line1\nline2\tend");
}

#[test]
fn item04_ods_styled_empty_cells_are_content_and_caps_are_reported() {
    // Row 0: data. Row 1: nothing but a filled cell. Row 2: data followed by a filled cell
    // repeated far beyond the per-cell repeat cap.
    let bytes = ods_with_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>head</text:p></table:table-cell></table:table-row>
<table:table-row><table:table-cell table:style-name="ce1"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell><table:table-cell table:style-name="ce1" table:number-columns-repeated="500"/></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("a.ods"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    let styled = sheet
        .get_cell(1, 0)
        .expect("a row holding only a styled cell must be kept");
    assert!(styled.value.is_empty());
    assert_ne!(styled.style_id, 0, "the fill style is attached");
    assert!(sheet.get_cell(2, 1).is_some(), "repeated fill starts at B3");
    assert_ne!(sheet.get_cell(2, 1).unwrap().style_id, 0);
    assert!(
        sheet.get_cell(2, 256).is_some(),
        "256 columns of fill are kept"
    );
    assert!(sheet.get_cell(2, 500).is_none(), "the repeat is capped");
    assert!(
        sheet.formatting_truncated,
        "dropping formatting to a cap must be reported"
    );
    assert!(
        !sheet.truncated,
        "formatting is not data: no truncation banner"
    );

    // No cap involved: nothing is reported.
    let small = ods_with_rows(
        r#"<table:table-row><table:table-cell table:style-name="ce1" table:number-columns-repeated="3"/></table:table-row>"#,
    );
    let wb = parse_bytes(&small, Some("b.ods"), &SecurityLimits::default()).unwrap();
    assert!(wb.sheets[0].get_cell(0, 2).is_some());
    assert!(!wb.sheets[0].truncated);
    assert!(!wb.sheets[0].formatting_truncated);
}

#[test]
fn item04_ods_million_row_formatting_run_still_opens() {
    // "Format the whole sheet": a filled cell repeated over every column of a million rows,
    // with real data after it.
    let bytes = ods_with_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>head</text:p></table:table-cell></table:table-row>
<table:table-row table:number-rows-repeated="1000000"><table:table-cell table:style-name="ce1" table:number-columns-repeated="16384"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>tail</text:p></table:table-cell></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("big.ods"), &SecurityLimits::default())
        .expect("a formatting-only run must never make the file fail to open");
    let sheet = &wb.sheets[0];
    assert_eq!(plain(&wb, 0, 0), "head");
    assert_eq!(
        plain(&wb, 1_000_001, 0),
        "tail",
        "rows after the run keep their place"
    );
    assert!(
        sheet.get_cell(1, 0).is_some(),
        "the start of the run is kept"
    );
    assert!(
        sheet.formatting_truncated,
        "the run was not expanded in full"
    );
    assert!(
        !sheet.truncated,
        "no value is missing, so no truncation banner"
    );
    assert!(wb.truncation_warnings.is_empty());
    // Work is bounded by counts, not by a clock: at most 1,024 rows of the run exist.
    assert!(sheet.get_cell(1_024, 0).is_some() || sheet.get_cell(900, 0).is_some());
    assert!(sheet.get_cell(1_025, 0).is_none());
    assert!(sheet.get_cell(999_999, 0).is_none());
    assert!(
        sheet.cells.len() <= SecurityLimits::default().max_materialized_cells / 2 + 2,
        "formatting may use at most half of the cell budget, got {}",
        sheet.cells.len()
    );
}

// ---------------------------------------------------------------------------------------
// Item 5: CSV integers that f64 cannot hold.
// ---------------------------------------------------------------------------------------

#[test]
fn item05_csv_integers_beyond_f64_precision_stay_text() {
    let csv = "id,n\n9007199254740993,1\n9007199254740992,2\n12345678901234567890,3\n12345678901234567891,4\n-9007199254740993,5\n42,6\n1.5,7\n";
    let wb = parse_bytes(csv.as_bytes(), Some("ids.csv"), &SecurityLimits::default()).unwrap();
    let cell = |r: u32| wb.sheets[0].get_cell(r, 0).unwrap().value.clone();

    assert!(
        matches!(cell(1), CellValue::Text(_)),
        "2^53+1 must not be rounded"
    );
    assert_eq!(plain(&wb, 1, 0), "9007199254740993");
    assert_eq!(
        cell(2),
        CellValue::Number(9_007_199_254_740_992.0),
        "2^53 is exact"
    );
    assert_eq!(plain(&wb, 3, 0), "12345678901234567890");
    assert_eq!(plain(&wb, 4, 0), "12345678901234567891");
    assert_ne!(
        plain(&wb, 3, 0),
        plain(&wb, 4, 0),
        "adjacent ids stay distinct"
    );
    assert!(matches!(cell(5), CellValue::Text(_)));
    assert_eq!(plain(&wb, 5, 0), "-9007199254740993");
    assert_eq!(cell(6), CellValue::Number(42.0));
    assert_eq!(cell(7), CellValue::Number(1.5));
}

// ---------------------------------------------------------------------------------------
// Item 6: cached results of functions this engine does not implement.
// ---------------------------------------------------------------------------------------

#[test]
fn item06_recalc_keeps_cached_results_of_unsupported_functions() {
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, num(5.0));
    // B1 = CUBEVALUE("Sales",A1), cached 120 by the authoring application.
    sheet.set_cell(
        0,
        1,
        formula("CUBEVALUE(\"Sales\",A1)", CellValue::Number(120.0)),
    );
    // C1 = B1+1 has no cached value: it must be computed from B1's cached 120.
    sheet.set_cell(0, 2, formula("B1+1", CellValue::Empty));
    // D1 = CUBEVALUE("Sales",A1) without any cached value: nothing to keep.
    sheet.set_cell(0, 3, formula("CUBEVALUE(\"Sales\",A1)", CellValue::Empty));
    // E1 uses a name that does not exist, cached 7.
    sheet.set_cell(0, 4, formula("NoSuchName*2", CellValue::Number(7.0)));
    let mut wb = workbook_with(sheet);

    let report = recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    let value = |c: u32| wb.sheets[0].get_cell(0, c).unwrap().value.clone();
    assert_eq!(
        value(1),
        CellValue::Number(120.0),
        "cached CUBEVALUE result survives"
    );
    assert_eq!(
        value(2),
        CellValue::Number(121.0),
        "dependent uses the cached value"
    );
    assert_eq!(value(3), CellValue::Error(CellError::Name));
    assert_eq!(value(4), CellValue::Number(7.0));
    assert_eq!(report.unsupported_cells, 2);
}

// ---------------------------------------------------------------------------------------
// Item 7: many large merged ranges.
// ---------------------------------------------------------------------------------------

#[test]
fn item07_large_merges_are_found_through_the_merge_index() {
    let mut sheet = Sheet::new("S");
    // 300,300 merges of 70 rows x 60 columns each (too large for the per-cell map),
    // tiled from row 10,000 down.
    const FIRST_ROW: u32 = 10_000;
    for stripe in 0..1_100u32 {
        for block in 0..273u32 {
            let r = FIRST_ROW + stripe * 70;
            let c = block * 60;
            sheet.merged_cells.push(MergedRange {
                start_row: r,
                start_col: c,
                end_row: r + 69,
                end_col: c + 59,
            });
        }
    }
    sheet.set_cell(0, 0, text("top"));
    sheet.set_cell(100_000, 16_383, num(1.0));
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sheet);

    // Frames far away from every merge used to compare each visible cell with all
    // 300,300 ranges.
    let vp = Viewport {
        zoom: 0.25,
        ..Default::default()
    };
    let dl = layout.build_display_list(&wb, sheet, &vp, &MetricTextMeasurer);
    assert!(!dl.commands.is_empty());
    // Pointer moves over unmerged cells take the same lookup, once per event.
    for i in 0..2_000u32 {
        let px = 200.0 + (i % 300) as f32;
        assert!(layout.hit_test(px, 100.0, &vp).is_some());
    }
    // Counted, not timed: a lookup probes the cell map and one tile of the single size
    // class in use, whether or not the cell is merged. It used to test all 300,300.
    assert!(!layout.merges_truncated());
    for (row, col) in [
        (0, 0),
        (5, 9),
        (9_999, 0),
        (FIRST_ROW, 0),
        (FIRST_ROW + 35_000, 8_000),
    ] {
        let cost = layout.merge_lookup_cost(row, col);
        // Two probes, plus at most 16 non-overlapping ranges of one class per tile.
        assert!(cost <= 18, "lookup at ({row},{col}) took {cost} steps");
    }
    assert!(layout.merge_index_entries() <= 4 * 300_300);

    // And the index still resolves a cell deep inside one of them to its anchor.
    let (anchor_row, anchor_col) = (FIRST_ROW + 700 * 70, 100 * 60);
    let vp = Viewport {
        show_headers: false,
        scroll_x: layout.col_offset(anchor_col + 30),
        scroll_y: layout.row_offset(anchor_row + 40),
        ..Default::default()
    };
    assert_eq!(
        layout.hit_test(2.0, 2.0, &vp),
        Some((anchor_row, anchor_col))
    );
    // The row just above the first stripe is not merged.
    let vp = Viewport {
        show_headers: false,
        scroll_x: 0.0,
        scroll_y: layout.row_offset(FIRST_ROW - 1),
        ..Default::default()
    };
    assert_eq!(layout.hit_test(2.0, 2.0, &vp), Some((FIRST_ROW - 1, 0)));
}

// ---------------------------------------------------------------------------------------
// Item 8: limits inside SUMIF / AVERAGEIF / COUNTBLANK.
// ---------------------------------------------------------------------------------------

#[test]
fn item08_conditional_aggregates_obey_step_and_range_limits() {
    let mut sheet = Sheet::new("S");
    for r in 0..5_000u32 {
        sheet.set_cell(r, 0, num(1.0));
    }
    let wb = workbook_with(sheet);
    let limit = CellValue::Error(CellError::Limit);

    let small_range = EvalLimits {
        max_range_elements: 100,
        ..Default::default()
    };
    let few_steps = EvalLimits {
        max_steps: 200,
        ..Default::default()
    };
    for f in [
        "SUMIF(A1:A5000,\">0\")",
        "AVERAGEIF(A1:A5000,\">0\")",
        "COUNTBLANK(A1:A5000)",
    ] {
        assert_eq!(
            evaluate_formula_str(&wb, 0, 0, 5, f, &small_range),
            limit,
            "{f} must respect max_range_elements"
        );
        assert_eq!(
            evaluate_formula_str(&wb, 0, 0, 5, f, &few_steps),
            limit,
            "{f} must respect max_steps"
        );
    }
    // Within the limits they still compute.
    assert_eq!(eval_num(&wb, "SUMIF(A1:A5000,\">0\")"), 5_000.0);
    assert_eq!(eval_num(&wb, "AVERAGEIF(A1:A5000,\">0\")"), 1.0);
    assert_eq!(eval_num(&wb, "COUNTBLANK(A1:B5000)"), 5_000.0);
}

// ---------------------------------------------------------------------------------------
// Item 9: text direction inside a cell.
// ---------------------------------------------------------------------------------------

fn has_rtl_letter(s: &str) -> bool {
    s.chars().any(|c| ('\u{0590}'..='\u{08FF}').contains(&c))
}

#[test]
fn item09_sheet_direction_aligns_cells_but_does_not_reorder_their_text() {
    let mut sheet = Sheet::new("S");
    sheet.right_to_left = true;
    sheet.set_cell(0, 0, num(-1234.5));
    sheet.set_cell(
        1,
        0,
        Cell {
            value: CellValue::Bool(true),
            ..Default::default()
        },
    );
    sheet.set_cell(
        2,
        0,
        Cell {
            value: CellValue::Error(CellError::Div0),
            ..Default::default()
        },
    );
    sheet.set_cell(3, 0, text("Total: 5"));
    sheet.set_cell(4, 0, text("مرحبا"));
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];
    let dl = GridLayout::for_sheet(sheet).build_display_list(
        &wb,
        sheet,
        &Viewport::default(),
        &MetricTextMeasurer,
    );

    let mut seen = 0;
    let mut english_align = None;
    let mut arabic_rtl = None;
    for cmd in &dl.commands {
        if let DisplayCommand::DrawText {
            text,
            style,
            h_align,
            ..
        } = cmd
        {
            seen += 1;
            if has_rtl_letter(text) {
                arabic_rtl = Some(style.rtl);
            } else {
                assert!(
                    !style.rtl,
                    "'{text}' has no right-to-left letters and must be laid out left-to-right"
                );
            }
            if text == "Total: 5" {
                english_align = Some(*h_align);
            }
        }
    }
    assert_eq!(seen, 5, "number, boolean, error and two texts");
    assert_eq!(arabic_rtl, Some(true));
    assert_eq!(
        english_align,
        Some(HorizontalAlign::Right),
        "the sheet direction still picks the default alignment"
    );

    // (Arabic text on a left-to-right sheet was right-to-left before this change as
    // well, so it is not asserted here: it would not tell old code from new.)
}

// ---------------------------------------------------------------------------------------
// Item 10: short UTF-16 Arabic CSV without a byte-order mark.
// ---------------------------------------------------------------------------------------

fn utf16(s: &str, little_endian: bool) -> Vec<u8> {
    s.encode_utf16()
        .flat_map(|u| {
            if little_endian {
                u.to_le_bytes()
            } else {
                u.to_be_bytes()
            }
        })
        .collect()
}

#[test]
fn item10_short_bomless_utf16_arabic_csv_is_decoded() {
    let limits = SecurityLimits::default();

    let wb = parse_bytes(&utf16("اسم\nعلي", true), Some("names.csv"), &limits).unwrap();
    assert_eq!(plain(&wb, 0, 0), "اسم");
    assert_eq!(plain(&wb, 1, 0), "علي");

    // No ASCII at all, so not a single NUL byte in the file.
    let wb = parse_bytes(&utf16("مرحبا", true), Some("word.csv"), &limits).unwrap();
    assert_eq!(plain(&wb, 0, 0), "مرحبا");

    let wb = parse_bytes(&utf16("اسم\nعلي", false), Some("be.csv"), &limits).unwrap();
    assert_eq!(plain(&wb, 0, 0), "اسم");
    assert_eq!(plain(&wb, 1, 0), "علي");

    // Plain UTF-8 Arabic and ASCII are unaffected.
    let wb = parse_bytes("اسم\nعلي".as_bytes(), Some("utf8.csv"), &limits).unwrap();
    assert_eq!(plain(&wb, 1, 0), "علي");
    let wb = parse_bytes(b"ab\ncd\n", Some("ascii.csv"), &limits).unwrap();
    assert_eq!(plain(&wb, 1, 0), "cd");
}

// ---------------------------------------------------------------------------------------
// Item 11: formula semantics.
// ---------------------------------------------------------------------------------------

#[test]
fn item11_defined_names_create_dependencies() {
    // 150 chains: column A reads column C through a name, column C is itself a formula.
    // Without an edge for the name, the order of A and C is arbitrary.
    let mut sheet = Sheet::new("S");
    let mut names = Vec::new();
    for r in 0..150u32 {
        let row = r + 1;
        sheet.set_cell(r, 0, formula(&format!("nm_{row}*2"), CellValue::Empty));
        sheet.set_cell(r, 1, num(row as f64));
        sheet.set_cell(r, 2, formula(&format!("B{row}+1"), CellValue::Empty));
        names.push((format!("nm_{row}"), format!("$C${row}")));
    }
    // A cycle that only exists through a name.
    sheet.set_cell(200, 0, formula("Loop+1", CellValue::Empty));
    let mut wb = workbook_with(sheet);
    for (name, target) in names {
        wb.defined_names.insert(name, target);
    }
    wb.defined_names
        .insert("Loop".to_string(), "$A$201".to_string());

    recalculate_workbook(&mut wb, &EvalLimits::default()).unwrap();
    for r in 0..150u32 {
        let expected = ((r + 1) as f64 + 1.0) * 2.0;
        assert_eq!(
            wb.sheets[0].get_cell(r, 0).unwrap().value,
            CellValue::Number(expected),
            "row {}",
            r + 1
        );
    }
    assert_eq!(
        wb.sheets[0].get_cell(200, 0).unwrap().value,
        CellValue::Error(CellError::Circular)
    );
}

#[test]
fn item11_comparisons_follow_excel_type_ordering() {
    let wb = workbook_with(Sheet::new("S"));
    let t = CellValue::Bool(true);
    let f = CellValue::Bool(false);

    // No equality across types.
    assert_eq!(eval(&wb, "1=\"1\""), f);
    assert_eq!(eval(&wb, "1<>\"1\""), t);
    assert_eq!(eval(&wb, "TRUE=1"), f);
    // Numbers < text < booleans.
    assert_eq!(eval(&wb, "\"a\">5"), t);
    assert_eq!(eval(&wb, "99999<\"a\""), t);
    assert_eq!(eval(&wb, "TRUE>\"zzz\""), t);
    assert_eq!(eval(&wb, "FALSE>1000"), t);
    // Same type: text is case-insensitive.
    assert_eq!(eval(&wb, "\"abc\"=\"ABC\""), t);
    assert_eq!(eval(&wb, "\"apple\"<\"banana\""), t);
    // A blank cell equals 0, "" and FALSE.
    assert_eq!(eval(&wb, "Z99=0"), t);
    assert_eq!(eval(&wb, "Z99=\"\""), t);

    // Relative tolerance: rounding noise is equal, different tiny numbers are not.
    assert_eq!(eval(&wb, "0.1+0.2=0.3"), t);
    assert_eq!(eval(&wb, "1E-13=2E-13"), f);
    assert_eq!(eval(&wb, "1E-13<2E-13"), t);
    assert_eq!(eval(&wb, "1000000=1000000.5"), f);
}

#[test]
fn item11_countif_and_sumif_support_wildcards() {
    let mut sheet = Sheet::new("S");
    for (r, (label, amount)) in [
        ("apple", 1.0),
        ("Apricot", 2.0),
        ("banana", 4.0),
        ("a*b", 8.0),
        ("what?", 16.0),
    ]
    .into_iter()
    .enumerate()
    {
        sheet.set_cell(r as u32, 0, text(label));
        sheet.set_cell(r as u32, 1, num(amount));
    }
    let wb = workbook_with(sheet);

    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"a*\")"), 3.0);
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"*an*\")"), 1.0);
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:A5,\"?????\")"),
        2.0,
        "apple and what?"
    );
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:A5,\"a~*b\")"),
        1.0,
        "~* is a literal star"
    );
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"what~?\")"), 1.0);
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"apple\")"), 1.0);
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"<>a*\")"), 2.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A5,\"ap*\",B1:B5)"), 3.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A5,\"*a\",B1:B5)"), 4.0);
    assert_eq!(eval_num(&wb, "COUNTIF(B1:B5,\">=4\")"), 3.0);
}

#[test]
fn item11_round_uses_the_decimal_value() {
    let wb = workbook_with(Sheet::new("S"));
    let close = |f: &str, expected: f64| {
        let got = eval_num(&wb, f);
        assert!(
            (got - expected).abs() < 1e-12,
            "{f} = {got}, expected {expected}"
        );
    };
    close("ROUND(1.005,2)", 1.01);
    close("ROUND(2.675,2)", 2.68);
    close("ROUND(-1.005,2)", -1.01);
    close("ROUND(1.004,2)", 1.0);
    close("ROUND(2.5,0)", 3.0);
    close("ROUND(1234.5678,-2)", 1200.0);
}

#[test]
fn item11_sum_coerces_literals_and_ignores_referenced_text_and_booleans() {
    let mut sheet = Sheet::new("S");
    sheet.set_cell(
        0,
        0,
        Cell {
            value: CellValue::Bool(true),
            ..Default::default()
        },
    );
    sheet.set_cell(1, 0, text("5"));
    sheet.set_cell(2, 0, num(10.0));
    let mut wb = workbook_with(sheet);
    wb.defined_names
        .insert("Flag".to_string(), "$A$1".to_string());

    // Written in the formula: coerced.
    assert_eq!(eval_num(&wb, "SUM(\"5\",1)"), 6.0);
    assert_eq!(eval_num(&wb, "SUM(TRUE,1)"), 2.0);
    assert_eq!(
        eval(&wb, "SUM(\"abc\")"),
        CellValue::Error(CellError::Value)
    );
    // Reached by reference: only numbers count, for a single cell and a range alike.
    assert_eq!(eval_num(&wb, "SUM(A1)"), 0.0);
    assert_eq!(eval_num(&wb, "SUM(A1:A1)"), 0.0);
    assert_eq!(eval_num(&wb, "SUM(A2)"), 0.0);
    assert_eq!(eval_num(&wb, "SUM(A2:A2)"), 0.0);
    assert_eq!(eval_num(&wb, "SUM(Flag)"), 0.0);
    assert_eq!(eval_num(&wb, "SUM(A1:A3)"), 10.0);
    assert_eq!(eval_num(&wb, "SUM(A1,A2,A3)"), 10.0);
    assert_eq!(eval_num(&wb, "AVERAGE(A1:A3)"), 10.0);
    assert_eq!(eval_num(&wb, "MAX(A1,A3)"), 10.0);
}

// ---------------------------------------------------------------------------------------
// Item 12: a hyperlink whose `ref` is a range.
// ---------------------------------------------------------------------------------------

#[test]
fn item12_xlsx_hyperlink_on_a_range_reaches_every_cell() {
    let bytes = xlsx_with_sheet(
        r#"<sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData><hyperlinks><hyperlink ref="A1:B2" location="S!C5" display="jump"/><hyperlink ref="D4" location="S!A1"/></hyperlinks>"#,
    );
    let wb = parse_bytes(&bytes, Some("links.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let cell = sheet
            .get_cell(r, c)
            .unwrap_or_else(|| panic!("({r},{c}) should carry the range's hyperlink"));
        let link = cell.hyperlink.as_ref().expect("hyperlink");
        assert_eq!(link.target.as_ref(), "S!C5");
    }
    assert_eq!(plain(&wb, 0, 0), "7", "an existing value is kept");
    assert!(sheet.get_cell(2, 0).is_none(), "nothing outside the range");
    assert_eq!(
        sheet
            .get_cell(3, 3)
            .unwrap()
            .hyperlink
            .as_ref()
            .unwrap()
            .target
            .as_ref(),
        "S!A1",
        "single-cell refs still work"
    );
}

// ---------------------------------------------------------------------------------------
// Item 13: scientific and fraction number formats.
// ---------------------------------------------------------------------------------------

#[test]
fn item13_scientific_formats_show_the_exponent_as_written() {
    let fmt = |v: f64, code: &str| format_value(&CellValue::Number(v), Some(code), false).text;
    assert_eq!(fmt(12345.0, "0.00E+00"), "1.23E+04");
    assert_eq!(fmt(0.000123, "0.00E+00"), "1.23E-04");
    assert_eq!(fmt(-12345.0, "0.00E+00"), "-1.23E+04");
    assert_eq!(fmt(0.0, "0.00E+00"), "0.00E+00");
    assert_eq!(fmt(999_999.0, "0.00E+00"), "1.00E+06");
    assert_eq!(fmt(12345.0, "0.0E-0"), "1.2E4");
    assert_eq!(fmt(0.00012, "0.0E-0"), "1.2E-4");
    assert_eq!(fmt(1.5e120, "0.00E+00"), "1.50E+120");
    // Engineering notation: the exponent is a multiple of three.
    assert_eq!(fmt(12345.0, "##0.0E+0"), "12.3E+3");
    assert_eq!(fmt(1_234_567.0, "##0.0E+0"), "1.2E+6");
}

#[test]
fn item13_fraction_formats_are_rendered_as_fractions() {
    let fmt = |v: f64, code: &str| format_value(&CellValue::Number(v), Some(code), false).text;
    assert_eq!(fmt(1.5, "# ?/?"), "1 1/2");
    assert_eq!(fmt(0.25, "# ?/?"), "1/4");
    assert_eq!(fmt(3.142857142857143, "# ?/?"), "3 1/7");
    assert_eq!(fmt(2.0, "# ?/?"), "2");
    assert_eq!(fmt(0.0, "# ?/?"), "0");
    assert_eq!(fmt(-1.5, "# ?/?"), "-1 1/2");
    assert_eq!(fmt(2.999999, "# ?/?"), "3");
    assert_eq!(fmt(0.3125, "# ??/??"), "5/16");
    assert_eq!(fmt(2.125, "# ?/8"), "2 1/8");
    assert_eq!(fmt(2.5, "# ??/16"), "2 8/16");
    assert_eq!(fmt(1.5, "?/?"), "3/2");
    // Dates with slashes are still dates, not fractions. Serial 45000 is 15 March 2023.
    assert_eq!(fmt(45_000.0, "m/d/yyyy"), "3/15/2023");
    assert_eq!(fmt(45_000.0, "mm/dd/yyyy"), "03/15/2023");
    assert_eq!(fmt(45_000.0, "d/m/yy"), "15/3/23");
    assert_eq!(fmt(45_000.5, "m/d/yyyy"), "3/15/2023");
    // And a fraction keeps being one next to a date-like slash count.
    assert_eq!(fmt(45_000.5, "# ?/?"), "45000 1/2");
    assert_eq!(fmt(-0.75, "# ?/?"), "-3/4");
    assert_eq!(fmt(0.5, "# ??/??"), "1/2");
}
