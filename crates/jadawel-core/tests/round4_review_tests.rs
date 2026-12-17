//! Regression tests for the fourth review round (PR #2, reviewed at `3b2b2a4`).
//!
//! Every test fails on `3b2b2a4`: either an assertion does, or the test uses an API that
//! round added because the behaviour could not be observed (or bounded) before.
//! No assertion depends on elapsed time: work is measured in steps, visits, probes and
//! scans. Neutral fixtures only.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use jadawel_core::formula::eval::MAX_CRITERIA_CHARS;
use jadawel_core::formula::{evaluate_formula_str, EvalLimits};
use jadawel_core::layout::{
    DisplayCommand, GridLayout, Viewport, MERGE_MAX_PER_BAND, MERGE_MAX_PER_TILE,
    MERGE_MAX_SIZE_CLASSES,
};
use jadawel_core::model::{
    Alignment, Cell, CellError, CellStyle, CellValue, FindMatcher, HorizontalAlign, MergedRange,
    Sheet, SourceFormat, Workbook, MAX_EXCEL_ROWS,
};
use jadawel_core::parser::xlsx::{MAX_HYPERLINK_CELL_VISITS, MAX_HYPERLINK_RANGE_CELLS};
use jadawel_core::text::{is_rtl_text, is_strong_rtl_char, strong_direction, MetricTextMeasurer};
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

const WB_XML: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/><sheet name="T" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
const WB_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#;

/// Builds a two-sheet XLSX whose `<worksheet>` elements contain `first` and `second`.
fn xlsx_with_sheets(first: &str, second: &str) -> Vec<u8> {
    let sheet = |inner: &str| {
        format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{inner}</worksheet>"#
        )
    };
    zip_entries(&[
        ("xl/workbook.xml", WB_XML.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WB_RELS.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet(first).as_bytes()),
        ("xl/worksheets/sheet2.xml", sheet(second).as_bytes()),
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

/// Limits under which only the step budget can stop an evaluation, never the clock.
fn steps_only(max_steps: usize) -> EvalLimits {
    EvalLimits {
        max_steps,
        max_duration: Duration::from_secs(24 * 60 * 60),
        ..Default::default()
    }
}

/// `(text, rtl, alignment)` of every text command of a default frame of `wb`'s sheet 0.
fn drawn_texts(wb: &Workbook) -> Vec<(String, bool, HorizontalAlign)> {
    let sheet = &wb.sheets[0];
    let dl = GridLayout::for_sheet(sheet).build_display_list(
        wb,
        sheet,
        &Viewport::default(),
        &MetricTextMeasurer,
    );
    dl.commands
        .iter()
        .filter_map(|c| match c {
            DisplayCommand::DrawText {
                text,
                style,
                h_align,
                ..
            } => Some((text.clone(), style.rtl, *h_align)),
            _ => None,
        })
        .collect()
}

fn drawn<'a>(
    texts: &'a [(String, bool, HorizontalAlign)],
    wanted: impl Fn(&str) -> bool,
    what: &str,
) -> &'a (String, bool, HorizontalAlign) {
    texts
        .iter()
        .find(|(t, _, _)| wanted(t))
        .unwrap_or_else(|| panic!("no drawn text for {what}; got {texts:?}"))
}

// ---------------------------------------------------------------------------------------
// Item 1: wildcard criteria have a work budget.
// ---------------------------------------------------------------------------------------

#[test]
fn item01_hostile_wildcard_pattern_runs_into_the_step_budget() {
    // "*aaa...ab" against cells of nothing but "a": the matcher restarts at every text
    // position and walks the whole literal run each time, about 4 million loop
    // iterations per cell. None of that was charged to any budget.
    let long = "a".repeat(20_000);
    let mut sheet = Sheet::new("S");
    for r in 0..50u32 {
        sheet.set_cell(r, 0, text(&long));
        sheet.set_cell(r, 1, num(1.0));
    }
    let wb = workbook_with(sheet);
    let limit = CellValue::Error(CellError::Limit);
    let pattern = "\"*\"&REPT(\"a\",200)&\"b\"";

    // 20,000 steps buy roughly 20 million iterations: five of the fifty cells.
    let limits = steps_only(20_000);
    for f in [
        format!("COUNTIF(A1:A50,{pattern})"),
        format!("SUMIF(A1:A50,{pattern},B1:B50)"),
        format!("AVERAGEIF(A1:A50,{pattern},B1:B50)"),
    ] {
        assert_eq!(
            evaluate_formula_str(&wb, 0, 60, 5, &f, &limits),
            limit,
            "{f} must charge wildcard matching to the step budget"
        );
    }

    // The same budget is ample for a pattern that is cheap on the same cells...
    assert_eq!(
        evaluate_formula_str(&wb, 0, 60, 5, "COUNTIF(A1:A50,\"b*\")", &limits),
        CellValue::Number(0.0)
    );
    assert_eq!(
        evaluate_formula_str(&wb, 0, 60, 5, "COUNTIF(A1:A50,\"a*\")", &limits),
        CellValue::Number(50.0)
    );
    // ...and the cost of the hostile one is counted, not timed: three cells need about
    // 12,000 steps (3 x ~4.0 million iterations / 1,024 per step), so with 50,000 steps
    // it completes, as zero, and with 5,000 it does not.
    assert_eq!(
        evaluate_formula_str(
            &wb,
            0,
            60,
            5,
            &format!("COUNTIF(A1:A3,{pattern})"),
            &steps_only(50_000)
        ),
        CellValue::Number(0.0)
    );
    assert_eq!(
        evaluate_formula_str(
            &wb,
            0,
            60,
            5,
            &format!("COUNTIF(A1:A3,{pattern})"),
            &steps_only(5_000)
        ),
        limit
    );
}

#[test]
fn item01_one_huge_cell_cannot_outrun_the_budget_inside_a_single_match() {
    // One cell, so per-cell ticks would never fire: the budget has to act inside the
    // matcher. 600,000 x 200 iterations would be needed; 1,000 steps allow about a million.
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text(&"a".repeat(600_000)));
    let wb = workbook_with(sheet);
    assert_eq!(
        evaluate_formula_str(
            &wb,
            0,
            5,
            5,
            "COUNTIF(A1,\"*\"&REPT(\"a\",200)&\"b\")",
            &steps_only(1_000)
        ),
        CellValue::Error(CellError::Limit)
    );
}

#[test]
fn item01_criteria_longer_than_255_characters_are_a_value_error() {
    let mut sheet = Sheet::new("S");
    for r in 0..5u32 {
        sheet.set_cell(r, 0, text("aaaa"));
        sheet.set_cell(r, 1, num(2.0));
    }
    // Criteria kept in cells: exactly at the limit, and one past it.
    sheet.set_cell(0, 3, text(&"a".repeat(MAX_CRITERIA_CHARS)));
    sheet.set_cell(1, 3, text(&"a".repeat(MAX_CRITERIA_CHARS + 1)));
    let wb = workbook_with(sheet);
    let value = CellValue::Error(CellError::Value);
    assert_eq!(MAX_CRITERIA_CHARS, 255);

    assert_eq!(eval(&wb, "COUNTIF(A1:A5,D1)"), CellValue::Number(0.0));
    assert_eq!(eval(&wb, "COUNTIF(A1:A5,D2)"), value);
    assert_eq!(eval(&wb, "SUMIF(A1:A5,D2,B1:B5)"), value);
    assert_eq!(eval(&wb, "AVERAGEIF(A1:A5,D2,B1:B5)"), value);
    // The reviewer's example: the pattern alone is refused, whatever the cells hold.
    assert_eq!(
        eval(&wb, "COUNTIF(A1:A5,\"*\"&REPT(\"a\",16000)&\"b\")"),
        value
    );
    // Ordinary wildcards are untouched.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"a*\")"), 5.0);
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A5,\"*a?a\")"), 5.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A5,\"aa??\",B1:B5)"), 10.0);
}

// ---------------------------------------------------------------------------------------
// Item 14: COUNTIF with a criterion that blank cells satisfy.
// ---------------------------------------------------------------------------------------

#[test]
fn item14_countif_blank_over_a_whole_column_counts_without_walking_it() {
    let mut sheet = Sheet::new("S");
    for r in 0..10u32 {
        sheet.set_cell(r, 0, num(r as f64));
    }
    sheet.set_cell(10, 0, text("x"));
    sheet.set_cell(11, 0, text(""));
    let wb = workbook_with(sheet);
    let rows = MAX_EXCEL_ROWS as f64;

    // 12 stored cells, one of which is an empty string: it used to be #LIMIT!.
    // The criterion "" matches the empty string as well as the cells that hold nothing.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A1048576,\"\")"), rows - 11.0);
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:B1048576,\"\")"),
        2.0 * rows - 11.0,
        "the empty column B counts in full"
    );
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A20,\"\")"), 9.0);
    // "Not blank" and "not x" over the same column. A cell holding an empty string is
    // not blank for "<>" (round 5, item 10), so all 12 stored cells count.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A1048576,\"<>\")"), 12.0);
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:A1048576,\"<>x\")"),
        rows - 1.0,
        "blank cells are not equal to x, as in Excel"
    );
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A1048576,\"x\")"), 1.0);
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A1048576,\">=5\")"), 5.0);

    // Stored cells are still charged: the limits apply to what is really visited.
    let small_range = EvalLimits {
        max_range_elements: 5,
        ..Default::default()
    };
    assert_eq!(
        evaluate_formula_str(&wb, 0, 0, 5, "COUNTIF(A1:A1048576,\"\")", &small_range),
        CellValue::Error(CellError::Limit)
    );
    assert_eq!(
        evaluate_formula_str(&wb, 0, 0, 5, "COUNTIF(A1:A1048576,\"\")", &steps_only(5)),
        CellValue::Error(CellError::Limit),
        "every stored cell costs a step"
    );
}

// ---------------------------------------------------------------------------------------
// Item 2: hyperlink ranges.
// ---------------------------------------------------------------------------------------

fn linked_cells(sheet: &Sheet) -> usize {
    sheet
        .cells
        .values()
        .filter(|c| c.hyperlink.is_some())
        .count()
}

fn link_target(sheet: &Sheet, row: u32, col: u32) -> String {
    sheet
        .get_cell(row, col)
        .and_then(|c| c.hyperlink.as_ref())
        .unwrap_or_else(|| panic!("({row},{col}) has no hyperlink"))
        .target
        .to_string()
}

#[test]
fn item02_one_hyperlink_range_is_applied_to_at_most_4096_cells() {
    // 100 x 100 cells.
    let bytes = xlsx_with_sheets(
        r#"<sheetData/><hyperlinks><hyperlink ref="A1:CV100" location="S!A1"/></hyperlinks>"#,
        "<sheetData/>",
    );
    let wb = parse_bytes(&bytes, Some("range.xlsx"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    assert_eq!(MAX_HYPERLINK_RANGE_CELLS, 4_096);
    assert_eq!(linked_cells(sheet), MAX_HYPERLINK_RANGE_CELLS);
    // Row by row: 40 full rows and 96 cells of the 41st.
    assert_eq!(link_target(sheet, 0, 0), "S!A1");
    assert_eq!(link_target(sheet, 40, 95), "S!A1");
    assert!(sheet.get_cell(40, 96).is_none());
    assert!(sheet.get_cell(99, 99).is_none());
    assert!(sheet.truncated, "the cut is reported");

    // A range of exactly 4,096 cells is complete and nothing is reported.
    let bytes = xlsx_with_sheets(
        r#"<sheetData/><hyperlinks><hyperlink ref="A1:BL64" location="S!A1"/></hyperlinks>"#,
        "<sheetData/>",
    );
    let wb = parse_bytes(&bytes, Some("fits.xlsx"), &SecurityLimits::default()).unwrap();
    assert_eq!(linked_cells(&wb.sheets[0]), 4_096);
    assert_eq!(link_target(&wb.sheets[0], 63, 63), "S!A1");
    assert!(!wb.sheets[0].truncated);
}

#[test]
fn item02_overlapping_hyperlink_ranges_share_one_workbook_wide_visit_budget() {
    // 400 links over the same 64 x 64 block: 1,638,400 cell visits, of which only the
    // first 4,096 create a cell. Overwrites were free, so 100,000 such links bought
    // 410 million visits. Each link names its own target to show which ones were applied.
    let mut links = String::new();
    for i in 1..=400 {
        links.push_str(&format!(r#"<hyperlink ref="A1:BL64" location="S!A{i}"/>"#));
    }
    let first = format!("<sheetData/><hyperlinks>{links}</hyperlinks>");
    let second = r#"<sheetData/><hyperlinks><hyperlink ref="A1:B2" location="T!A1"/></hyperlinks>"#;
    let bytes = xlsx_with_sheets(&first, second);
    let wb = parse_bytes(&bytes, Some("overlap.xlsx"), &SecurityLimits::default())
        .expect("too many link visits must not make the file fail to open");
    let sheet = &wb.sheets[0];
    assert_eq!(MAX_HYPERLINK_CELL_VISITS, 1_000_000);
    assert_eq!(linked_cells(sheet), 4_096);

    // 244 links are applied in full (999,424 visits); link 245 gets the last 576 visits,
    // which are the first 576 cells in row order (9 rows of 64); the rest get none.
    assert_eq!(link_target(sheet, 0, 0), "S!A245");
    assert_eq!(link_target(sheet, 8, 63), "S!A245");
    assert_eq!(link_target(sheet, 9, 0), "S!A244");
    assert_eq!(link_target(sheet, 63, 63), "S!A244");
    assert!(sheet.truncated, "links that were not applied are reported");

    // The budget is for the workbook, not per sheet: nothing is left for sheet two.
    let other = &wb.sheets[1];
    assert_eq!(linked_cells(other), 0);
    assert!(other.truncated);
}

// ---------------------------------------------------------------------------------------
// Item 3: the merged-range index.
// ---------------------------------------------------------------------------------------

/// Upper bound of one lookup: a probe of the cell map, then per size class one probe
/// and a full tile list, then one probe and one full band of the row-band list.
const MERGE_LOOKUP_BOUND: usize =
    2 + MERGE_MAX_SIZE_CLASSES * (1 + MERGE_MAX_PER_TILE) + MERGE_MAX_PER_BAND;

#[test]
fn item03_dense_valid_merges_are_all_found() {
    // 3,000 columns, each with two stacked merges of 1 column x 2,049 rows (one cell too
    // large for the per-cell map). They do not overlap, so the file is valid; the row
    // band index kept only 1,024 ranges per band and silently lost the others.
    let mut sheet = Sheet::new("S");
    for c in 0..3_000u32 {
        for stack in 0..2u32 {
            let start = 100 + stack * 2_049;
            sheet.merged_cells.push(MergedRange {
                start_row: start,
                start_col: c,
                end_row: start + 2_048,
                end_col: c,
            });
        }
    }
    sheet.set_cell(0, 0, text("top"));
    let layout = GridLayout::for_sheet(&sheet);
    assert!(!layout.merges_truncated(), "valid merges are never dropped");

    let mut worst = 0usize;
    for c in 0..3_000u32 {
        for (row, start) in [
            (100, 100),
            (1_000, 100),
            (2_148, 100),
            (2_149, 2_149),
            (4_197, 2_149),
        ] {
            let found = layout
                .merged_range_at(row, c)
                .unwrap_or_else(|| panic!("the merge holding ({row},{c}) was lost"));
            assert_eq!((found.start_row, found.start_col), (start, c));
            assert_eq!((found.end_row, found.end_col), (start + 2_048, c));
            worst = worst.max(layout.merge_lookup_cost(row, c));
        }
        assert_eq!(layout.merged_range_at(99, c), None);
        assert_eq!(layout.merged_range_at(4_198, c), None);
        worst = worst.max(layout.merge_lookup_cost(99, c));
    }
    assert!(layout.merged_range_at(1_000, 3_000).is_none());
    // One size class, at most two ranges of it per tile: a handful of steps per lookup,
    // not a scan of a band holding thousands of ranges.
    assert!(worst <= 4, "a lookup took {worst} steps");
    // Memory is linear: each range sits in at most four tiles (25 million band entries
    // could be reached before).
    assert!(layout.merge_index_entries() <= 4 * 6_000);

    // Hit testing goes through the same index: a cell deep inside resolves to its anchor.
    let vp = Viewport {
        show_headers: false,
        scroll_x: layout.col_offset(2_500),
        scroll_y: layout.row_offset(3_000),
        ..Default::default()
    };
    assert_eq!(layout.hit_test(2.0, 2.0, &vp), Some((2_149, 2_500)));
}

#[test]
fn item03_full_height_merges_in_thousands_of_columns_are_all_found() {
    // More "tall" ranges than the old short list of 1,024 could hold.
    let mut sheet = Sheet::new("S");
    for c in 0..2_000u32 {
        sheet.merged_cells.push(MergedRange {
            start_row: 0,
            start_col: c * 2,
            end_row: MAX_EXCEL_ROWS - 1,
            end_col: c * 2,
        });
    }
    let layout = GridLayout::for_sheet(&sheet);
    assert!(!layout.merges_truncated());
    for c in 0..2_000u32 {
        for row in [0, 77_777, MAX_EXCEL_ROWS - 1] {
            let found = layout
                .merged_range_at(row, c * 2)
                .unwrap_or_else(|| panic!("the merge of column {} was lost", c * 2));
            assert_eq!((found.start_row, found.start_col), (0, c * 2));
            assert!(layout.merge_lookup_cost(row, c * 2) <= 4);
            assert_eq!(layout.merged_range_at(row, c * 2 + 1), None);
        }
    }
    assert!(layout.merge_index_entries() <= 4 * 2_000);
}

#[test]
fn item03_overlapping_merges_are_capped_in_total_and_the_loss_is_reported() {
    // 50,000 tall ranges that all overlap: each crossed hundreds of row bands, about
    // 25 million band entries in all.
    let mut sheet = Sheet::new("S");
    for i in 0..50_000u32 {
        sheet.merged_cells.push(MergedRange {
            start_row: i % 7,
            start_col: 0,
            end_row: 16_000 + i,
            end_col: 1 + (i % 50),
        });
    }
    sheet.set_cell(0, 0, text("top"));
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];
    let layout = GridLayout::for_sheet(sheet);

    assert!(
        layout.merges_truncated(),
        "ranges that could not be indexed must be reported"
    );
    // Total memory: a few tiles per size class, each capped. Far below one entry per
    // range, let alone one per range and band.
    let entries = layout.merge_index_entries();
    assert!(entries > 0);
    assert!(
        entries <= 5_000,
        "{entries} entries for 50,000 overlapping ranges"
    );

    // Every lookup stays within the documented bound, inside and outside the ranges.
    for (row, col) in [
        (0, 0),
        (3, 1),
        (10_000, 20),
        (60_000, 49),
        (70_000, 60),
        (5, 9_000),
    ] {
        let cost = layout.merge_lookup_cost(row, col);
        assert!(
            cost <= MERGE_LOOKUP_BOUND,
            "lookup at ({row},{col}) took {cost} steps"
        );
    }
    // What was indexed still works, and a frame can be built.
    assert!(layout.merged_range_at(10_000, 1).is_some());
    assert_eq!(layout.merged_range_at(5, 9_000), None);
    let dl = layout.build_display_list(&wb, sheet, &Viewport::default(), &MetricTextMeasurer);
    assert!(!dl.commands.is_empty());
}

#[test]
fn item03_size_classes_and_tiles_have_explicit_caps() {
    // Ranges anchored at A1 with every combination of 21 heights and 4 widths. All but
    // the smallest are too large for the per-cell map: 83 size classes, 19 more than
    // the tile index keeps. Since round 5 those 19 go to the row-band list instead of
    // being dropped (see `round5_review_tests.rs`).
    let mut many = Sheet::new("Many");
    for i in 0..21u32 {
        for j in 11..15u32 {
            many.merged_cells.push(MergedRange {
                start_row: 0,
                start_col: 0,
                end_row: (1u32 << i) - 1,
                end_col: (1u32 << j) - 1,
            });
        }
    }
    let layout = GridLayout::for_sheet(&many);
    assert_eq!(MERGE_MAX_SIZE_CLASSES, 64);
    assert!(
        !layout.merges_truncated(),
        "the classes past the cap are kept in bands"
    );
    assert_eq!(layout.merge_index_entries(), 64);
    assert!(layout.merge_band_entries() > 0);
    assert!(layout.merge_lookup_cost(0, 0) <= MERGE_LOOKUP_BOUND);
    assert!(layout.merge_lookup_cost(1_000_000, 16_000) <= MERGE_LOOKUP_BOUND);

    // 60 classes fit: nothing is reported and each range is found where only it reaches.
    let mut fits = Sheet::new("Fits");
    for i in 0..20u32 {
        for j in 12..15u32 {
            fits.merged_cells.push(MergedRange {
                start_row: 0,
                start_col: 0,
                end_row: (1u32 << i) - 1,
                end_col: (1u32 << j) - 1,
            });
        }
    }
    let layout = GridLayout::for_sheet(&fits);
    assert!(!layout.merges_truncated());
    assert_eq!(layout.merge_index_entries(), 60);
    let tallest = layout
        .merged_range_at((1 << 19) - 1, 0)
        .expect("tallest ranges");
    assert_eq!(tallest.end_row, (1 << 19) - 1);
    let widest = layout
        .merged_range_at((1 << 19) - 1, (1 << 14) - 1)
        .expect("widest");
    assert_eq!(
        (widest.end_row, widest.end_col),
        ((1 << 19) - 1, (1 << 14) - 1)
    );

    // More identical-size ranges in one tile than a tile lists (only overlapping input
    // can do that): the extra ones are left out, and that is reported.
    let mut stacked = Sheet::new("Stacked");
    for i in 0..(MERGE_MAX_PER_TILE as u32 + 8) {
        stacked.merged_cells.push(MergedRange {
            start_row: 4_096 + i,
            start_col: 0,
            end_row: 4_096 + i + 3_000,
            end_col: 0,
        });
    }
    let layout = GridLayout::for_sheet(&stacked);
    assert!(layout.merges_truncated());
    assert!(layout.merged_range_at(4_096, 0).is_some());
}

// ---------------------------------------------------------------------------------------
// Item 4: only strong characters decide text direction.
// ---------------------------------------------------------------------------------------

#[test]
fn item04_bidi_classes_of_the_arabic_blocks() {
    // Strong right-to-left: letters (R, AL).
    for c in [
        '\u{05D0}', '\u{0627}', '\u{0645}', '\u{06CC}', '\u{0710}', '\u{FE8D}', '\u{200F}',
    ] {
        assert_eq!(strong_direction(c), Some(true), "U+{:04X}", c as u32);
        assert!(is_strong_rtl_char(c));
    }
    // Strong left-to-right.
    for c in ['A', 'z', '\u{00E9}', '\u{03A9}', '\u{0416}'] {
        assert_eq!(strong_direction(c), Some(false), "U+{:04X}", c as u32);
    }
    // Weak or neutral, although inside the Arabic blocks: Arabic-Indic digits,
    // Extended Arabic-Indic digits, percent, decimal and thousands separators, the Arabic
    // comma, a number sign, a combining mark. And ASCII digits and punctuation.
    for c in [
        '\u{0660}', '\u{0665}', '\u{0669}', '\u{06F0}', '\u{06F9}', '\u{066A}', '\u{066B}',
        '\u{066C}', '\u{060C}', '\u{0600}', '\u{064B}', '5', '-', '%', ' ', ',',
    ] {
        assert_eq!(
            strong_direction(c),
            None,
            "U+{:04X} is not a strong character",
            c as u32
        );
        assert!(!is_strong_rtl_char(c));
    }

    // First strong character decides; weak ones are skipped.
    assert!(
        !is_rtl_text("\u{0661}\u{0662}\u{0663} Total"),
        "Arabic-Indic digits, then Latin"
    );
    assert!(!is_rtl_text("\u{060C}Total"), "Arabic comma, then Latin");
    assert!(
        !is_rtl_text("\u{0661}\u{0662}\u{066B}\u{0665}\u{066A}"),
        "a number has no direction"
    );
    assert!(!is_rtl_text("-1,234.50"));
    assert!(is_rtl_text(
        "\u{0661}\u{0662}\u{0663} \u{0645}\u{062C}\u{0645}\u{0648}\u{0639}"
    ));
    assert!(is_rtl_text("123 \u{05E9}\u{05DC}\u{05D5}\u{05DD}"));
    assert!(!is_rtl_text(
        "Total \u{0645}\u{062C}\u{0645}\u{0648}\u{0639}"
    ));
}

#[test]
fn item04_numbers_in_arabic_indic_digits_stay_left_to_right() {
    let mut wb = workbook_with(Sheet::new("S"));
    let native_number = wb.add_style(CellStyle {
        num_fmt_id: 200,
        num_fmt_code: Some(Arc::from("[$-2000000]#,##0.0")),
        ..Default::default()
    });
    let native_fraction = wb.add_style(CellStyle {
        num_fmt_id: 201,
        num_fmt_code: Some(Arc::from("[$-2000000]# ?/?")),
        ..Default::default()
    });
    let fraction = wb.add_style(CellStyle {
        num_fmt_id: 202,
        num_fmt_code: Some(Arc::from("# ?/?")),
        ..Default::default()
    });
    {
        let sheet = &mut wb.sheets[0];
        sheet.set_cell(
            0,
            0,
            Cell {
                style_id: native_number,
                ..num(-1234.5)
            },
        );
        sheet.set_cell(
            1,
            0,
            Cell {
                style_id: native_fraction,
                ..num(-1.5)
            },
        );
        sheet.set_cell(
            2,
            0,
            Cell {
                style_id: fraction,
                ..num(-1.5)
            },
        );
        sheet.set_cell(3, 0, text("\u{0661}\u{0662}\u{0663} Total"));
        sheet.set_cell(4, 0, text("\u{060C}Total"));
        sheet.set_cell(
            5,
            0,
            text("\u{0661}\u{0662}\u{0663} \u{0645}\u{062C}\u{0645}\u{0648}\u{0639}"),
        );
    }
    let texts = drawn_texts(&wb);
    assert_eq!(texts.len(), 6, "{texts:?}");
    let is_native_digit = |c: char| ('\u{0660}'..='\u{0669}').contains(&c);

    // -1234.5 in "[$-2000000]#,##0.0": five Arabic-Indic digits. They are weak, so the
    // cell is laid out left-to-right and the minus stays in front of the number.
    let (shown, rtl, align) = drawn(
        &texts,
        |t| t.chars().filter(|&c| is_native_digit(c)).count() == 5,
        "the native-digit number",
    );
    assert_eq!(shown, "-\u{0661},\u{0662}\u{0663}\u{0664}.\u{0665}");
    assert!(
        !rtl,
        "a number in Arabic-Indic digits was laid out right-to-left"
    );
    assert_eq!(
        *align,
        HorizontalAlign::Right,
        "numbers stay right-aligned on an LTR sheet"
    );

    // A negative fraction, in native and in ASCII digits.
    let (shown, rtl, _) = drawn(
        &texts,
        |t| t.contains('/') && t.chars().any(is_native_digit),
        "the native-digit fraction",
    );
    assert_eq!(shown, "-\u{0661} \u{0661}/\u{0662}");
    assert!(
        !rtl,
        "a fraction in Arabic-Indic digits was laid out right-to-left"
    );
    let (_, rtl, _) = drawn(&texts, |t| t == "-1 1/2", "the fraction");
    assert!(!rtl);

    // Text: digits and the Arabic comma do not make English text right-to-left...
    let (_, rtl, align) = drawn(
        &texts,
        |t| t == "\u{0661}\u{0662}\u{0663} Total",
        "digits + Latin",
    );
    assert!(
        !rtl,
        "Arabic-Indic digits before Latin text resolved right-to-left"
    );
    assert_eq!(*align, HorizontalAlign::Left);
    let (_, rtl, align) = drawn(&texts, |t| t == "\u{060C}Total", "comma + Latin");
    assert!(
        !rtl,
        "an Arabic comma before Latin text resolved right-to-left"
    );
    assert_eq!(*align, HorizontalAlign::Left);
    // ...and Arabic letters after digits still do.
    let (_, rtl, align) = drawn(&texts, |t| t.ends_with('\u{0639}'), "digits + Arabic");
    assert!(rtl);
    assert_eq!(*align, HorizontalAlign::Right);
}

#[test]
fn item04_explicit_reading_order_still_wins_for_text() {
    let mut wb = workbook_with(Sheet::new("S"));
    let forced_rtl = wb.add_style(CellStyle {
        alignment: Alignment {
            reading_order: 2,
            ..Default::default()
        },
        ..Default::default()
    });
    {
        let sheet = &mut wb.sheets[0];
        sheet.set_cell(
            0,
            0,
            Cell {
                style_id: forced_rtl,
                ..text("\u{0661}\u{0662}\u{0663} Total")
            },
        );
        // A number has no strong right-to-left character: left-to-right whatever the
        // reading order says.
        sheet.set_cell(
            1,
            0,
            Cell {
                style_id: forced_rtl,
                ..num(-7.25)
            },
        );
    }
    let texts = drawn_texts(&wb);
    assert!(drawn(&texts, |t| t.ends_with("Total"), "forced RTL text").1);
    assert!(!drawn(&texts, |t| t == "-7.25", "number").1);
}

// ---------------------------------------------------------------------------------------
// Item 15: ODS formatting caps are not data loss.
// ---------------------------------------------------------------------------------------

#[test]
fn item15_an_ordinary_wide_fill_does_not_raise_the_truncation_banner() {
    // Fill A:AZ (52 columns) on a data row and on a row with nothing else.
    let bytes = ods_with_rows(
        r#"<table:table-row><table:table-cell table:style-name="ce1" table:number-columns-repeated="52"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell><table:table-cell table:style-name="ce1" table:number-columns-repeated="51"/></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("fill.ods"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    for row in 0..2u32 {
        for col in 1..52u32 {
            let cell = sheet
                .get_cell(row, col)
                .unwrap_or_else(|| panic!("fill missing at ({row},{col})"));
            assert_ne!(cell.style_id, 0);
        }
    }
    assert_eq!(plain(&wb, 1, 0), "x");
    assert!(sheet.get_cell(0, 52).is_none());
    assert!(!sheet.truncated, "a 52-column fill is not truncation");
    assert!(
        !sheet.formatting_truncated,
        "and no formatting was dropped either"
    );
    assert!(wb.truncation_warnings.is_empty());
}

#[test]
fn item15_dropped_formatting_has_its_own_flag_and_never_costs_data() {
    // A fill over all 16,384 columns: formatting is cut at the cap. That is recorded in
    // `formatting_truncated`; the data flag and the warning list stay clean.
    let bytes = ods_with_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell><table:table-cell table:style-name="ce1" table:number-columns-repeated="16383"/></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("wide.ods"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    assert!(
        sheet.get_cell(0, 256).is_some(),
        "256 columns of fill are kept"
    );
    assert!(sheet.get_cell(0, 257).is_none());
    assert!(sheet.formatting_truncated);
    assert!(!sheet.truncated, "no value was lost");
    assert!(wb.truncation_warnings.is_empty());

    // 3,000 data rows, each followed by that fill: 768,000 formatted empty cells would
    // be more than the whole cell budget. Formatting stops at its own allowance; the
    // file opens and every value is there.
    let limits = SecurityLimits::default();
    let bytes = ods_with_rows(
        r#"<table:table-row table:number-rows-repeated="3000"><table:table-cell office:value-type="string"><text:p>x</text:p></table:table-cell><table:table-cell table:style-name="ce1" table:number-columns-repeated="16383"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>tail</text:p></table:table-cell></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("rows.ods"), &limits)
        .expect("formatting must never make a file fail to open");
    let sheet = &wb.sheets[0];
    for row in [0u32, 1, 1_500, 2_999] {
        assert_eq!(plain(&wb, row, 0), "x", "row {row}");
    }
    assert_eq!(plain(&wb, 3_000, 0), "tail");
    assert!(sheet.formatting_truncated);
    assert!(!sheet.truncated);
    let styled = sheet.cells.values().filter(|c| c.value.is_empty()).count();
    assert!(styled > 0);
    assert!(
        styled <= limits.max_materialized_cells / 2,
        "{styled} formatted empty cells exceed the formatting allowance"
    );
    assert_eq!(
        sheet.cells.len() - styled,
        3_001,
        "all data cells are present"
    );
}

// ---------------------------------------------------------------------------------------
// Test 19: hidden ODS runs that hold only formatting.
// ---------------------------------------------------------------------------------------

#[test]
fn test19_hidden_styled_only_ods_runs_are_hidden_in_full() {
    // Row 0: data. Rows 1..=5000: hidden, nothing but a filled cell (more rows than a
    // formatting run is expanded to). Row 5001: data. Rows 5002..=5004: a short hidden
    // styled run. Row 5005: data.
    let bytes = ods_with_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>head</text:p></table:table-cell></table:table-row>
<table:table-row table:visibility="collapse" table:number-rows-repeated="5000"><table:table-cell table:style-name="ce1" table:number-columns-repeated="3"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>middle</text:p></table:table-cell></table:table-row>
<table:table-row table:visibility="filter" table:number-rows-repeated="3"><table:table-cell table:style-name="ce1"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>tail</text:p></table:table-cell></table:table-row>"#,
    );
    let wb = parse_bytes(&bytes, Some("hidden.ods"), &SecurityLimits::default()).unwrap();
    let sheet = &wb.sheets[0];
    assert_eq!(plain(&wb, 0, 0), "head");
    assert_eq!(
        plain(&wb, 5_001, 0),
        "middle",
        "rows after the run keep their place"
    );
    assert_eq!(plain(&wb, 5_005, 0), "tail");

    // The whole run is hidden, including the part beyond what was expanded.
    for row in [1u32, 2, 500, 1_024, 1_025, 2_000, 4_999, 5_000] {
        assert!(
            sheet.is_row_hidden(row),
            "row {row} of the hidden run is visible"
        );
    }
    for row in [5_002u32, 5_003, 5_004] {
        assert!(
            sheet.is_row_hidden(row),
            "row {row} of the short hidden run is visible"
        );
    }
    for row in [0u32, 5_001, 5_005] {
        assert!(
            !sheet.is_row_hidden(row),
            "data row {row} must stay visible"
        );
    }

    // The formatting of the expanded part is kept, on hidden rows.
    let styled = sheet.get_cell(1, 2).expect("styled cell of the hidden run");
    assert!(styled.value.is_empty());
    assert_ne!(styled.style_id, 0);
    assert!(sheet.get_cell(5_003, 0).is_some());
    // The long run was not expanded in full, which is formatting only: no banner.
    assert!(sheet.formatting_truncated);
    assert!(!sheet.truncated);
    assert!(wb.truncation_warnings.is_empty());

    // The layout agrees: hidden rows take no space, so "middle" follows "head" directly.
    let layout = GridLayout::for_sheet(sheet);
    let one_row = layout.row_offset(1) - layout.row_offset(0);
    assert!(one_row > 0.0);
    assert!(
        (layout.row_offset(5_001) - layout.row_offset(1)).abs() < 0.01,
        "5,000 hidden rows must have no height"
    );
    assert!((layout.row_offset(5_005) - layout.row_offset(5_002)).abs() < 0.01);
}

// ---------------------------------------------------------------------------------------
// Test 18: Find work is counted, not timed.
// ---------------------------------------------------------------------------------------

#[test]
fn test18_find_scans_a_shared_string_once_whatever_the_number_of_cells() {
    // 20,000 cells sharing one 4 MiB string, plus three cells with their own text.
    let big: Arc<str> = Arc::from("A".repeat(4 << 20));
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
    for r in 0..3u32 {
        sheet.set_cell(r, 1, text(&format!("own text {r}")));
    }
    let wb = workbook_with(sheet);
    let sheet = &wb.sheets[0];

    let mut matcher = FindMatcher::new("no-such-text");
    let (hits, next) = sheet.find_cells_batch_with(&mut matcher, &wb, None, 100_000);
    assert!(hits.is_empty());
    assert!(next.is_none(), "one batch covers the whole sheet");
    assert_eq!(
        matcher.scans(),
        4,
        "20,003 cells hold four distinct strings: four scans, not one per cell"
    );

    let mut matcher = FindMatcher::new("aaa");
    let (hits, _) = sheet.find_cells_batch_with(&mut matcher, &wb, None, 100_000);
    assert_eq!(hits.len(), 20_000, "case-insensitive match in every cell");
    assert_eq!(matcher.scans(), 4);
    // A second pass over the same cells with the same matcher scans nothing new.
    let (hits, _) = sheet.find_cells_batch_with(&mut matcher, &wb, None, 100_000);
    assert_eq!(hits.len(), 20_000);
    assert_eq!(matcher.scans(), 4);
}
