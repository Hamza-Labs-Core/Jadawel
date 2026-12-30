// SPDX-License-Identifier: MPL-2.0
//! A copy of a workbook with unsaved changes, for the case that the app does not get to
//! close. It is an Excel file, whatever the workbook was opened from.
//!
//! A save may refuse: the opened file cannot be kept whole, or the new one would be too
//! large to open again. A copy never does for these reasons. It then holds what the model
//! holds, and names the rest.
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::accepted::AcceptedLosses;
use crate::error::{JadawelError, Result};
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

/// A mistake in the writer is no reason to lose the work either.
fn tried<T>(what: impl FnOnce() -> Result<T>) -> Result<T> {
    let failed = || JadawelError::MalformedContent("it failed".into());
    catch_unwind(AssertUnwindSafe(what)).unwrap_or_else(|_| Err(failed()))
}

/// Read a copy again. Whether it is all of `wb`. What nobody can read is no copy.
fn is_whole(bytes: &[u8], wb: &Workbook) -> Result<bool> {
    let again = read(bytes)?;
    let is_cut = |wb: &Workbook| {
        !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|sheet| sheet.truncated)
    };
    Ok(again.sheets.len() == wb.sheets.len() && (is_cut(wb) || !is_cut(&again)))
}

/// Write a copy of `wb`. `accepted` is what the user agreed to lose at the last save. It
/// is read again here, so do not call this on the thread of a window.
pub fn write(mut wb: Workbook, kind: ExcelKind, accepted: &AcceptedLosses) -> Result<WorkCopy> {
    let lost = |wb: &Workbook| -> Vec<LossKind> {
        let losses = tried(|| Ok(losses_on_save_as(wb, kind)));
        // What cannot be told may be missing.
        losses.map_or(vec![LossKind::Other], |losses| {
            losses.iter().map(|loss| loss.kind).collect()
        })
    };
    let whole = tried(|| {
        let bytes = write_excel(&wb, kind)?;
        if !is_whole(&bytes, &wb)? {
            let less = "a part is missing when it is read again";
            return Err(JadawelError::MalformedContent(less.into()));
        }
        Ok(bytes)
    });
    match whole {
        Ok(bytes) => {
            let is_known = tried(|| Ok(accepted.cover(&wb, kind))).unwrap_or(false);
            let lost = if is_known { Vec::new() } else { lost(&wb) };
            return Ok(WorkCopy { bytes, lost });
        }
        Err(error) => tracing::info!(%error, "the copy of unsaved work is a plain one"),
    }
    wb.source = None;
    // Nothing comes after this one. A part of the work, and saying so, is better than nothing.
    let (bytes, has_all) = tried(|| {
        let bytes = rebuild(&wb, kind, Budget::COPY)?;
        let has_all = is_whole(&bytes, &wb)?;
        Ok((bytes, has_all))
    })?;
    let mut lost = lost(&wb);
    if !has_all && !lost.contains(&LossKind::Other) {
        lost.push(LossKind::Other);
    }
    Ok(WorkCopy { bytes, lost })
}

/// Read a copy again. It is our own file, and may be larger than one that a save writes.
/// `title` is the name of the workbook. What the copy has not is in its note, so the
/// workbook can be edited all the same.
pub fn open(bytes: &[u8], title: &str) -> Result<Workbook> {
    let mut wb = read(bytes)?;
    wb.title = title.to_owned();
    wb.truncation_warnings.clear();
    for sheet in &mut wb.sheets {
        sheet.truncated = false;
    }
    Ok(wb)
}

fn read(bytes: &[u8]) -> Result<Workbook> {
    // More than a workbook on a desktop may have, so nothing of it is left out here.
    let usual = SecurityLimits::desktop();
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
    crate::parser::parse_bytes(bytes, Some("copy.xlsx"), &limits)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_read_again_is_no_copy() {
        let mut book = crate::EditSession::new_blank(false).workbook().clone();
        let bytes = write_excel(&book, ExcelKind::Xlsx).unwrap();
        assert!(is_whole(&bytes, &book).unwrap());
        assert!(is_whole(&bytes[..bytes.len() / 2], &book).is_err());
        book.sheets.push(crate::Sheet::new("Second"));
        assert!(!is_whole(&bytes, &book).unwrap(), "a sheet is missing");
        assert!(tried(|| -> Result<()> { panic!("a mistake") }).is_err());
    }
}
