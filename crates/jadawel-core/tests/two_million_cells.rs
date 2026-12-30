// SPDX-License-Identifier: MPL-2.0
//! Alone in its program, so that the memory it reports is its own.
mod large;
mod package;

use std::sync::{Mutex, PoisonError};

/// Two workbooks at a time would need the memory of both.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn two_million_numeric_xlsx_round_trip() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    large::round_trip(400_000);
    large::check_memory("2,000,000 cells of .xlsx");
}

#[test]
#[cfg_attr(debug_assertions, ignore = "takes minutes without optimization")]
fn two_million_numeric_ods_round_trip() {
    let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    large::sparse_ods_round_trip(400_000);
    large::check_memory("2,000,000 cells of .ods");
}
