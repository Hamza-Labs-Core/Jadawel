#![no_main]

use libfuzzer_sys::fuzz_target;

use jadawel_core::formula::{recalculate_workbook, EvalLimits};
use jadawel_core::layout::{GridLayout, Viewport};
use jadawel_core::{parse_bytes, MetricTextMeasurer, SecurityLimits};

fuzz_target!(|data: &[u8]| {
    let limits = SecurityLimits {
        max_input_bytes: 2 * 1024 * 1024,
        max_zip_entries: 256,
        max_entry_uncompressed_bytes: 2 * 1024 * 1024,
        max_total_uncompressed_bytes: 4 * 1024 * 1024,
        max_materialized_cells: 10_000,
        max_materialized_bytes: 4 * 1024 * 1024,
        max_ods_repeat_work: 100_000,
        ..SecurityLimits::default()
    };

    if let Ok(mut wb) = parse_bytes(data, None, &limits) {
        let eval_limits = EvalLimits {
            max_steps: 10_000,
            max_depth: 32,
            max_duration: std::time::Duration::from_millis(50),
            max_range_elements: 2_000,
            max_aggregate_elements: None,
        };
        let _ = recalculate_workbook(&mut wb, &eval_limits);
        if let Some(sheet) = wb.sheets.first() {
            let layout = GridLayout::for_sheet(sheet);
            let vp = Viewport::default();
            let _ = layout.build_display_list(&wb, sheet, &vp, &MetricTextMeasurer);
        }
    }
});
