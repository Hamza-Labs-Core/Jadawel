// SPDX-License-Identifier: MPL-2.0
//! References to whole columns and rows, such as `A:A` or `$4:$6`.
use super::*;

/// Where a range is after rows or columns are inserted or deleted. `None` when all of it
/// is gone. A range that ends at the edge of the sheet keeps its end there, and one that
/// goes from edge to edge stays as it is.
pub(super) fn shift_span(lo: u32, hi: u32, at: u32, delta: i64, limit: u32) -> Option<(u32, u32)> {
    if delta > 0 {
        if lo == 0 && hi + 1 == limit {
            return Some((lo, hi));
        }
        let moved = |index: u32| {
            if index >= at {
                i64::from(index) + delta
            } else {
                i64::from(index)
            }
        };
        let last = i64::from(limit) - 1;
        let lo = moved(lo);
        return (lo <= last).then(|| (lo as u32, moved(hi).min(last) as u32));
    }
    let count = u32::try_from(-delta).unwrap_or(u32::MAX);
    let end = at.saturating_add(count);
    if lo >= at && hi < end {
        return None;
    }
    if lo == 0 && hi + 1 == limit {
        return Some((lo, hi));
    }
    if hi < at {
        return Some((lo, hi));
    }
    if lo >= end {
        return Some((lo - count, hi - count));
    }
    let lo = lo.min(at);
    let hi = if hi >= end {
        hi - count
    } else {
        at.checked_sub(1)?
    };
    (lo <= hi).then_some((lo, hi))
}

/// The length of a reference to whole columns or rows at the start of `slice`, and what it
/// is after rows or columns are inserted or deleted. Nothing when it is gone.
pub(super) fn shift_whole_axis(
    slice: &str,
    at: u32,
    delta: i64,
    is_row: bool,
) -> Option<(usize, Option<String>)> {
    let columns = parse_whole_col_range(slice);
    let is_cols = columns.is_some();
    let (len, a, b) = columns.or_else(|| parse_whole_row_range(slice))?;
    if is_cols == is_row {
        return Some((len, Some(slice[..len].to_string())));
    }
    let limit = if is_row {
        MAX_EXCEL_ROWS
    } else {
        MAX_EXCEL_COLS
    };
    let (lo, hi) = (a.index.min(b.index), a.index.max(b.index));
    let shifted = shift_span(lo, hi, at, delta, limit).map(|span| {
        if span == (lo, hi) {
            return slice[..len].to_string();
        }
        let (first, last) = if a.index <= b.index {
            span
        } else {
            (span.1, span.0)
        };
        let write = |abs: bool, index: u32| {
            let name = if is_row {
                (index + 1).to_string()
            } else {
                crate::write::col_index_to_letters(index)
            };
            format!("{}{name}", if abs { "$" } else { "" })
        };
        format!("{}:{}", write(a.abs, first), write(b.abs, last))
    });
    Some((len, shifted))
}

/// The length of a reference to cells, or to whole columns or rows.
pub(super) fn reference_len(slice: &str) -> Option<usize> {
    parse_a1_cell_or_range(slice)
        .map(|(len, _)| len)
        .or_else(|| parse_whole_col_range(slice).map(|(len, ..)| len))
        .or_else(|| parse_whole_row_range(slice).map(|(len, ..)| len))
}
