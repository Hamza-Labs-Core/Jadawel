//! Regression tests for the fifth review round (PR #2, reviewed at `8451199`).
//!
//! Every test fails on `8451199`: an assertion does, or the test uses an API that round
//! added. No assertion depends on elapsed time. Neutral fixtures only.

use std::sync::Arc;
use std::time::Duration;

use jadawel_core::formula::{evaluate_formula_str, EvalLimits};
use jadawel_core::layout::{
    GridLayout, MERGE_MAX_BAND_ENTRIES, MERGE_MAX_PER_BAND, MERGE_MAX_PER_TILE,
    MERGE_MAX_SIZE_CLASSES,
};
use jadawel_core::model::{Cell, CellError, CellValue, MergedRange, Sheet, SourceFormat, Workbook};
use jadawel_core::{parse_bytes, SecurityLimits};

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

// ---------------------------------------------------------------------------------------
// Item 7: merges past the size-class cap are still found.
// ---------------------------------------------------------------------------------------

/// Ranges anchored at A1 in 83 size classes (see the round 4 test of the same shape):
/// 64 go to the tile index, the last 19 (65,536 rows and taller) to the row-band list.
fn sheet_with_83_size_classes() -> Sheet {
    let mut sheet = Sheet::new("Many");
    for i in 0..21u32 {
        for j in 11..15u32 {
            sheet.merged_cells.push(MergedRange {
                start_row: 0,
                start_col: 0,
                end_row: (1u32 << i) - 1,
                end_col: (1u32 << j) - 1,
            });
        }
    }
    sheet
}

#[test]
fn item07_merges_past_the_size_class_cap_are_found_through_the_row_bands() {
    let layout = GridLayout::for_sheet(&sheet_with_83_size_classes());
    assert_eq!(MERGE_MAX_SIZE_CLASSES, 64);
    assert!(
        !layout.merges_truncated(),
        "19 classes past the cap used to be dropped and reported; now they are kept"
    );
    assert_eq!(
        layout.merge_index_entries(),
        64,
        "the tile index is still capped"
    );
    // 3 ranges of 65,536 rows (256 bands each) and 4 each of 2^17 .. 2^20 rows.
    assert_eq!(
        layout.merge_band_entries(),
        3 * 256 + 4 * (512 + 1_024 + 2_048 + 4_096)
    );

    // Only the largest range reaches the last cell of the sheet, and only the four
    // tallest reach its last row: all of them are past the cap.
    let last = layout
        .merged_range_at((1 << 20) - 1, (1 << 14) - 1)
        .expect("the full-sheet range is past the class cap and must still be found");
    assert_eq!((last.end_row, last.end_col), ((1 << 20) - 1, (1 << 14) - 1));
    let tallest = layout
        .merged_range_at((1 << 20) - 1, 0)
        .expect("a range of 2^20 rows");
    assert_eq!(tallest.end_row, (1 << 20) - 1);
    let tall = layout
        .merged_range_at((1 << 17) - 1, (1 << 14) - 1)
        .expect("a range of at least 2^17 rows");
    assert!(tall.end_row >= (1 << 17) - 1 && tall.end_col == (1 << 14) - 1);
    // A cell no range covers is still a miss.
    assert_eq!(layout.merged_range_at((1 << 20) - 1, 1 << 14), None);

    // The lookup stays bounded by constants.
    let bound = 2 + MERGE_MAX_SIZE_CLASSES * (1 + MERGE_MAX_PER_TILE) + MERGE_MAX_PER_BAND;
    for (r, c) in [
        (0, 0),
        ((1 << 20) - 1, (1 << 14) - 1),
        (70_000, 3),
        (5, 16_383),
    ] {
        assert!(
            layout.merge_lookup_cost(r, c) <= bound,
            "lookup at ({r}, {c})"
        );
    }
}

#[test]
fn item07_the_row_band_list_is_small_and_says_so_when_it_overflows() {
    // One band holds MERGE_MAX_PER_BAND ranges: 19 are there already, 50 more ranges of
    // a class past the cap, all touching rows 0..256, do not fit.
    let mut crowded = sheet_with_83_size_classes();
    for k in 0..50u32 {
        crowded.merged_cells.push(MergedRange {
            start_row: k,
            start_col: 0,
            end_row: k + (1 << 16) - 1,
            end_col: (1 << 14) - 1,
        });
    }
    const { assert!(19 + 50 > MERGE_MAX_PER_BAND) };
    let layout = GridLayout::for_sheet(&crowded);
    assert!(
        layout.merges_truncated(),
        "a full band is reported, not silent"
    );
    assert!(layout.merged_range_at(0, 0).is_some());

    // The list as a whole holds MERGE_MAX_BAND_ENTRIES entries: ten more full-height
    // ranges (4,096 bands each) do not all fit, although no single band is full.
    let mut tall = sheet_with_83_size_classes();
    for k in 0..10u32 {
        tall.merged_cells.push(MergedRange {
            start_row: 0,
            start_col: k,
            end_row: (1 << 20) - 1,
            end_col: (1 << 14) - 1 - (1 << 13) + k,
        });
    }
    let layout = GridLayout::for_sheet(&tall);
    assert!(layout.merge_band_entries() <= MERGE_MAX_BAND_ENTRIES);
    assert!(
        layout.merges_truncated(),
        "the total cap is reported as well"
    );
}

// ---------------------------------------------------------------------------------------
// Item 8: CSV direction detection counts strong characters only.
// ---------------------------------------------------------------------------------------

fn csv_is_rtl(content: &str) -> bool {
    let wb = parse_bytes(
        content.as_bytes(),
        Some("data.csv"),
        &SecurityLimits::default(),
    )
    .expect("csv parses");
    wb.sheets[0].right_to_left
}

#[test]
fn item08_csv_direction_ignores_weak_characters_and_counts_every_ltr_letter() {
    // Arabic-Indic digits are numbers, not right-to-left text: 20 of them used to
    // outvote the seven Latin letters of the header.
    assert!(!csv_is_rtl("id,value\n1,١٢٣٤٥٦٧٨٩٠\n2,٩٨٧٦٥٤٣٢١٠\n"));
    // Arabic percent sign, decimal and thousands separators are weak as well.
    assert!(!csv_is_rtl("rate,total\n٪٥٠,١٢٬٣٤٥٫٦٧\n٪٧٥,٩٨٬٧٦٥٫٤٣\n"));

    // Letters of a left-to-right script other than ASCII count as left-to-right: one
    // Arabic name in a Cyrillic file used to make the whole sheet right-to-left.
    assert!(!csv_is_rtl("имя,город\nАнна,Москва\nعلي,Казань\n"));
    assert!(!csv_is_rtl("όνομα,πόλη\nΆννα,Αθήνα\nعمر,Πάτρα\n"));

    // Arabic text is still right-to-left, with either kind of digits next to it.
    assert!(csv_is_rtl("الاسم,المبلغ\nأحمد,١٥٠٠\nفاطمة,2300\n"));
    // And a file with more Latin than Arabic letters is left-to-right.
    assert!(!csv_is_rtl("name,city,note\nAhmed,Riyadh,علي\n"));
}

// ---------------------------------------------------------------------------------------
// Item 9: SUMIF / AVERAGEIF and criteria cells that hold nothing.
// ---------------------------------------------------------------------------------------

#[test]
fn item09_sumif_and_averageif_count_blank_criteria_cells_like_countif() {
    // Column A is empty; column B holds 1, 2, 3.
    let mut sheet = Sheet::new("S");
    for r in 0..3u32 {
        sheet.set_cell(r, 1, num((r + 1) as f64));
    }
    let wb = workbook_with(sheet);
    // The example of the review: every (blank) criteria cell is "not x".
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\"<>x\",B1:B3)"), 6.0);
    assert_eq!(eval_num(&wb, "AVERAGEIF(A1:A3,\"<>x\",B1:B3)"), 2.0);
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:A3,\"<>x\")"),
        3.0,
        "same cells as COUNTIF"
    );
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\"\",B1:B3)"), 6.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\"=\",B1:B3)"), 6.0);
    // Criteria that a blank cell does not meet still give nothing.
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\"x\",B1:B3)"), 0.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\">0\",B1:B3)"), 0.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A3,\"<>\",B1:B3)"), 0.0);
    assert_eq!(
        eval(&wb, "AVERAGEIF(A1:A3,\"x\",B1:B3)"),
        CellValue::Error(CellError::Div0)
    );

    // Mixed: A2 is "x", A3 is "y", A1 and A4 hold nothing; B is 1, 2, 3, 4.
    let mut sheet = Sheet::new("S");
    for r in 0..4u32 {
        sheet.set_cell(r, 1, num((r + 1) as f64));
    }
    sheet.set_cell(1, 0, text("x"));
    sheet.set_cell(2, 0, text("y"));
    // A number far below, and a text cell in B that must not be summed.
    sheet.set_cell(999_999, 1, num(100.0));
    sheet.set_cell(5, 1, text("not a number"));
    let wb = workbook_with(sheet);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A4,\"<>x\",B1:B4)"), 1.0 + 3.0 + 4.0);
    assert_eq!(eval_num(&wb, "AVERAGEIF(A1:A4,\"<>x\",B1:B4)"), 8.0 / 3.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A4,\"\",B1:B4)"), 1.0 + 4.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A4,\"x\",B1:B4)"), 2.0);
    // Whole columns: about a million blank criteria cells match, and only the stored
    // cells of the sum range are visited.
    assert_eq!(
        eval_num(&wb, "SUMIF(A1:A1048576,\"<>x\",B1:B1048576)"),
        1.0 + 3.0 + 4.0 + 100.0
    );
    // The sum range is anchored at its first cell and takes the shape of the criteria
    // range: C1:C4 is empty, so nothing is summed; B2:B5 pairs A1 with B2, and so on.
    assert_eq!(eval_num(&wb, "SUMIF(A1:A4,\"<>x\",C1:C4)"), 0.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A4,\"<>x\",B2)"), 2.0 + 4.0);

    // The stored cells that are visited are charged to the budget.
    let tight = EvalLimits {
        max_steps: 3,
        max_duration: Duration::from_secs(24 * 60 * 60),
        ..Default::default()
    };
    assert_eq!(
        evaluate_formula_str(
            &wb,
            0,
            50,
            50,
            "SUMIF(A1:A1048576,\"<>x\",B1:B1048576)",
            &tight
        ),
        CellValue::Error(CellError::Limit)
    );
    let few = EvalLimits {
        max_range_elements: 3,
        ..Default::default()
    };
    assert_eq!(
        evaluate_formula_str(
            &wb,
            0,
            50,
            50,
            "SUMIF(A1:A1048576,\"<>x\",B1:B1048576)",
            &few
        ),
        CellValue::Error(CellError::Limit)
    );
}

// ---------------------------------------------------------------------------------------
// Item 10: "<>" and "=" against a cell that holds an empty string.
// ---------------------------------------------------------------------------------------

#[test]
fn item10_an_empty_string_is_not_blank_for_the_bare_operators() {
    // A1 holds "" (what a formula returning "" leaves), A2 a number, A3 text; A4:A10
    // hold nothing. B1:B10 hold 1.
    let mut sheet = Sheet::new("S");
    sheet.set_cell(0, 0, text(""));
    sheet.set_cell(1, 0, num(1.0));
    sheet.set_cell(2, 0, text("x"));
    for r in 0..10u32 {
        sheet.set_cell(r, 1, num(1.0));
    }
    let wb = workbook_with(sheet);

    // "<>" counts everything that is not truly empty, the empty string included.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A10,\"<>\")"), 3.0);
    // "=" counts the truly empty cells only.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A10,\"=\")"), 7.0);
    // "" keeps matching both.
    assert_eq!(eval_num(&wb, "COUNTIF(A1:A10,\"\")"), 8.0);
    // The three partition the range consistently.
    assert_eq!(
        eval_num(&wb, "COUNTIF(A1:A10,\"<>\")+COUNTIF(A1:A10,\"=\")"),
        10.0
    );
    // SUMIF and AVERAGEIF follow the same rule.
    assert_eq!(eval_num(&wb, "SUMIF(A1:A10,\"<>\",B1:B10)"), 3.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A10,\"=\",B1:B10)"), 7.0);
    assert_eq!(eval_num(&wb, "SUMIF(A1:A10,\"\",B1:B10)"), 8.0);
}
