//! Regression tests for the sixth review round (PR #2, reviewed at `aceef00`).
//!
//! No assertion depends on elapsed time. Neutral fixtures only.

use jadawel_core::layout::{
    GridLayout, MERGE_MAX_BAND_ENTRIES, MERGE_MAX_BAND_WORK, MERGE_MAX_PER_BAND,
    MERGE_MAX_SIZE_CLASSES,
};
use jadawel_core::model::{MergedRange, Sheet};

/// Item 1: building the row-band list is bounded even when every band is full.
///
/// The shape of the review: all 64 size classes are taken, and then 49,000 distinct
/// ranges of one more class arrive, each 1,008 bands tall, all over the same rows. The
/// first 64 fill those bands (64,512 entries, under the cap on entries, so that cap
/// never stops the rest). Every later range used to visit its 1,008 full bands and add
/// nothing: 49 million lookups on the UI thread when the sheet is opened.
#[test]
fn item01_full_row_bands_are_not_visited_again_and_again() {
    const BANDS: usize = 1_008;
    const TALL: u32 = 49_000;
    let mut sheet = Sheet::new("Hostile");
    // 64 size classes: 16 heights (2 .. 65,536 rows) by 4 widths (2,048 .. 16,384).
    for i in 1..17u32 {
        for j in 11..15u32 {
            sheet.merged_cells.push(MergedRange {
                start_row: 0,
                start_col: 0,
                end_row: (1u32 << i) - 1,
                end_col: (1u32 << j) - 1,
            });
        }
    }
    // 7 first rows by 7,000 first columns: 49,000 distinct ranges of one class (more
    // than 2^17 rows, more than 2^13 columns), all ending on the same last cell.
    let last_row = (BANDS as u32) * 256 - 1;
    for start_row in 0..7u32 {
        for start_col in 0..7_000u32 {
            sheet.merged_cells.push(MergedRange {
                start_row,
                start_col,
                end_row: last_row,
                end_col: (1 << 14) - 1,
            });
        }
    }
    assert_eq!(sheet.merged_cells.len(), 64 + TALL as usize);

    let layout = GridLayout::for_sheet(&sheet);
    assert_eq!(MERGE_MAX_SIZE_CLASSES, 64);
    assert_eq!(
        layout.merge_index_entries(),
        64,
        "the 64 classes went to the tile index"
    );
    // The premise: the bands fill up without reaching the cap on entries, so that cap
    // does not end the work.
    assert_eq!(layout.merge_band_entries(), MERGE_MAX_PER_BAND * BANDS);
    assert!(layout.merge_band_entries() + BANDS <= MERGE_MAX_BAND_ENTRIES);

    // The bound: a constant, not ranges x bands.
    assert_eq!(MERGE_MAX_BAND_WORK, 2 * MERGE_MAX_BAND_ENTRIES);
    assert!(
        layout.merge_band_visits() <= MERGE_MAX_BAND_WORK,
        "{} band visits for {TALL} ranges of {BANDS} bands",
        layout.merge_band_visits()
    );
    assert!(layout.merge_band_visits() >= layout.merge_band_entries());
    assert!(
        (TALL as usize) * BANDS > 300 * MERGE_MAX_BAND_WORK,
        "without it: 49 million"
    );
    assert!(
        layout.merges_truncated(),
        "the ranges left out are reported"
    );

    // What was filed is still found, below the 64 smaller ranges and in the last band.
    for row in [70_000, last_row] {
        let found = layout
            .merged_range_at(row, (1 << 14) - 1)
            .expect("a tall range covers this cell");
        assert_eq!((found.end_row, found.end_col), (last_row, (1 << 14) - 1));
    }
    assert_eq!(layout.merged_range_at(last_row + 1, (1 << 14) - 1), None);
}
