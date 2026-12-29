// SPDX-License-Identifier: MPL-2.0
//! Dedicated process-isolated tracing test for open-format parsing & serialization.
//! Running in its own integration test binary avoids `tracing-core` callsite-interest
//! races against concurrent tests that run with `NoSubscriber`.

#![cfg(all(feature = "logging", not(target_arch = "wasm32")))]

use std::sync::{Arc, Mutex};

use jadawel_core::write::{write_delimited, CsvExportOptions};
use jadawel_core::{
    parse_bytes, write_fods, write_markdown, write_ods, write_ots, EditSession,
    MarkdownExportOptions, SecurityLimits,
};

#[test]
fn open_format_tracing_is_structured_and_redacts_canaries() {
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
        .with_ansi(false)
        .with_writer({
            let log = log.clone();
            move || log.clone()
        })
        .finish();
    tracing::subscriber::set_global_default(subscriber)
        .expect("isolated tracing test binary has no prior global subscriber");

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
    for expected in ["ods", "ots", "fods", "md", "csv"] {
        assert!(
            text.contains(expected),
            "expected structured format label {expected:?} in tracing output: {text}"
        );
    }
    for canary in [canary_sheet, canary_cell, "CanaryDir88", "canary_file_66"] {
        assert!(
            !text.contains(canary),
            "privacy canary {canary:?} leaked into tracing output: {text}"
        );
    }
}
