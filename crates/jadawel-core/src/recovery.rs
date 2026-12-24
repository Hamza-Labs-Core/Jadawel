// SPDX-License-Identifier: MPL-2.0
//! A copy of a workbook with unsaved changes, for the case that the app does not get to
//! close. It is an Excel file, whatever the workbook was opened from.
//!
//! A save may refuse: the opened file cannot be kept whole, or the new one would be too
//! large to open again. A copy never does for these reasons. It then holds what the model
//! holds, and names the rest.
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::accepted::AcceptedLosses;
use crate::error::Result;
use crate::excel_kind::ExcelKind;
use crate::losses::{losses_on_save_as, LossKind};
use crate::model::Workbook;
use crate::security::SecurityLimits;
use crate::write::{rebuild, write_excel, Budget};

/// A copy of unsaved work.
#[derive(Debug, Clone)]
pub struct WorkCopy {
    pub bytes: Vec<u8>,
    /// What the workbook has and the copy has not. Empty if that is nothing the user has
    /// not accepted already.
    pub lost: Vec<LossKind>,
}

/// Write a copy of `wb`. `accepted` is what the user agreed to lose at the last save.
pub fn write(mut wb: Workbook, kind: ExcelKind, accepted: &AcceptedLosses) -> Result<WorkCopy> {
    let lost = |wb: &Workbook| {
        let losses = losses_on_save_as(wb, kind);
        losses.iter().map(|loss| loss.kind).collect()
    };
    // A mistake in the writer is no reason to lose the work either.
    let saved = catch_unwind(AssertUnwindSafe(|| {
        let bytes = write_excel(&wb, kind)?;
        let lost = match accepted.cover(&wb, kind) {
            true => Vec::new(),
            false => lost(&wb),
        };
        Result::Ok(WorkCopy { bytes, lost })
    }));
    match saved {
        Ok(Ok(copy)) => return Ok(copy),
        Ok(Err(error)) => tracing::info!(%error, "the copy of unsaved work is a plain one"),
        Err(_) => tracing::warn!("the writer failed; the copy of unsaved work is a plain one"),
    }
    wb.source = None;
    let bytes = rebuild(&wb, kind, Budget::COPY)?;
    Ok(WorkCopy {
        bytes,
        lost: lost(&wb),
    })
}

/// Read a copy again. It is our own file, and may be larger than one that a save writes.
/// `title` is the name of the workbook.
pub fn open(bytes: &[u8], title: &str) -> Result<Workbook> {
    let usual = SecurityLimits::default();
    let limits = SecurityLimits {
        max_input_bytes: 1 << 30,
        max_zip_entries: 65_536,
        max_entry_uncompressed_bytes: 1 << 30,
        max_total_uncompressed_bytes: 2 << 30,
        // Deflate reaches about 1000.
        max_compression_ratio: 2_000.0,
        max_xml_nodes: 64_000_000,
        max_materialized_cells: usual.max_materialized_cells * 2,
        max_materialized_bytes: 1 << 30,
        max_merged_cells: usual.max_merged_cells * 4,
        max_sheets: usual.max_sheets * 4,
        ..usual
    };
    let mut wb = crate::parser::parse_bytes(bytes, Some("copy.xlsx"), &limits)?;
    wb.title = title.to_owned();
    Ok(wb)
}

/// The name of a loss in the note beside a copy. It never changes.
pub fn loss_name(kind: LossKind) -> String {
    format!("{kind:?}")
}

/// The loss with this name. One that only another version knows is [`LossKind::Other`].
pub fn loss_named(name: &str) -> LossKind {
    let mut known = LossKind::ALL.iter().copied();
    known
        .find(|&kind| loss_name(kind) == name)
        .unwrap_or(LossKind::Other)
}
