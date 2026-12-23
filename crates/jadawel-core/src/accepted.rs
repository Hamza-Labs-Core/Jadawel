// SPDX-License-Identifier: MPL-2.0
//! What a user has agreed to lose from the open file.
//!
//! The opened file stays in memory, so [`losses_on_save`] names the same losses again
//! after a save. This remembers what the last save left out, to ask only about more.
use std::collections::HashSet;

use crate::losses::{losses_on_save, LossKind};
use crate::model::Workbook;

/// One kind of content of one sheet, or of the workbook. A sheet is known by its place in
/// the opened file and its name, so that another sheet never passes for it.
type Lost = (LossKind, Option<(Option<String>, String)>);

/// The losses of the last save. Empty for a file that was just opened.
#[derive(Debug, Clone, Default)]
pub struct AcceptedLosses(HashSet<Lost>);

impl AcceptedLosses {
    /// What a save of `wb` leaves out now. Take it once the file is saved: what the file
    /// has again after an undo is no longer accepted.
    pub fn of(wb: &Workbook) -> Self {
        let sheet = |index: usize| {
            let sheet = &wb.sheets[index];
            let part = sheet.kept.as_ref().map(|kept| kept.part().to_owned());
            (part, sheet.name.clone())
        };
        let mut lost = HashSet::new();
        for loss in losses_on_save(wb) {
            if loss.sheets.is_empty() {
                lost.insert((loss.kind, None));
            }
            for index in loss.sheets {
                lost.insert((loss.kind, Some(sheet(index))));
            }
        }
        Self(lost)
    }

    /// Whether a save of `wb` leaves out nothing that was not accepted before.
    pub fn cover(&self, wb: &Workbook) -> bool {
        Self::of(wb).0.is_subset(&self.0)
    }
}
