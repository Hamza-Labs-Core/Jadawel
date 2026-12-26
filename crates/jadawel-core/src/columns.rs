// SPDX-License-Identifier: MPL-2.0
//! The columns of a sheet that have a size, a format or a mark of their own.
use crate::model::ColumnSpec;
use std::collections::{btree_map, BTreeMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Width before conversion to pixels and its independent Excel flags.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExcelWidth {
    pub width: Option<f64>,
    pub custom: bool,
    pub best_fit: bool,
}

/// Width of a digit in the usual font, Calibri 11.
const DIGIT_PX: f64 = 7.0;

/// The pixels of a `width` in a file. Such a width is in digits of the usual font and has
/// the 5 pixels of padding in it, unlike the one that Excel shows: a column of 64 pixels
/// is 9.140625 in the file and 8.43 in Excel. ECMA-376 part 1, 18.3.1.13.
pub fn file_width_to_px(width: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    let half = (128.0 / DIGIT_PX).trunc();
    let px = ((256.0 * f64::from(width) + half) / 256.0 * DIGIT_PX).trunc();
    px.clamp(1.0, 2000.0) as f32
}

/// The `width` in a file that gives this many pixels, in 1/256 as Excel writes it.
pub(crate) fn px_to_file_width(px: f32) -> f64 {
    // At most the 255 digits that Excel allows, and their padding.
    let px = f64::from(px).clamp(1.0, 255.0 * DIGIT_PX + 5.0);
    (px / DIGIT_PX * 256.0).trunc() / 256.0
}

/// Used like the map that it holds. Copies share the map until one of them changes, so
/// undo steps of a sheet with a width on all its columns do not hold thousands of
/// entries each.
#[derive(Debug, Clone, Default)]
pub struct Columns(Arc<BTreeMap<u32, ColumnSpec>>);

impl Columns {
    /// Size of the map, or nothing if `seen` has it already.
    pub(crate) fn unshared_bytes(&self, seen: &mut HashSet<usize>) -> usize {
        if self.is_empty() || !seen.insert(Arc::as_ptr(&self.0) as usize) {
            return 0;
        }
        self.len() * (std::mem::size_of::<ColumnSpec>() + 8)
    }
}

impl Deref for Columns {
    type Target = BTreeMap<u32, ColumnSpec>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Columns {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl PartialEq for Columns {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl IntoIterator for Columns {
    type Item = (u32, ColumnSpec);
    type IntoIter = btree_map::IntoIter<u32, ColumnSpec>;

    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).into_iter()
    }
}

impl<'a> IntoIterator for &'a Columns {
    type Item = (&'a u32, &'a ColumnSpec);
    type IntoIter = btree_map::Iter<'a, u32, ColumnSpec>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_in_files_are_the_ones_of_excel() {
        // What Excel and XlsxWriter write for these many pixels.
        for (px, width) in [
            (12.0, 1.7109375),
            (64.0, 9.140625),
            (145.0, 20.7109375),
            (1790.0, 255.7109375),
        ] {
            assert_eq!(px_to_file_width(px), width);
            assert_eq!(file_width_to_px(width as f32), px);
        }
        for px in 1..=1790 {
            let px = px as f32;
            assert_eq!(file_width_to_px(px_to_file_width(px) as f32), px);
        }
        assert_eq!(file_width_to_px(0.0), 0.0);
        assert_eq!(file_width_to_px(f32::NAN), 0.0);
    }

    #[test]
    fn copies_share_their_columns_until_one_changes() {
        let mut first = Columns::default();
        for col in 0..100 {
            first.insert(col, ColumnSpec::default());
        }
        let mut second = first.clone();
        let mut seen = HashSet::new();
        assert!(first.unshared_bytes(&mut seen) >= 100 * 8);
        assert_eq!(second.unshared_bytes(&mut seen), 0);
        assert!(first == second);
        second.remove(&5);
        assert!(second.unshared_bytes(&mut seen) > 0);
        assert!(first != second && first.len() == 100);
    }
}
