// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::filter::{AutoFilter, FilterRule};
use icu_collator::Collator;
use icu_locale_core::locale;
use std::collections::BTreeSet;

fn invalid(reason: &str) -> JadawelError {
    JadawelError::MalformedContent(reason.into())
}

impl EditSession {
    /// First row holds column titles. Applying another column refines the same filter.
    pub fn filter_values(
        &mut self,
        index: usize,
        range: MergedRange,
        column: u32,
        values: BTreeSet<String>,
    ) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, range.end_row, range.end_col)?;
        if range.start_row >= range.end_row
            || !(range.start_col..=range.end_col).contains(&column)
            || values.is_empty()
        {
            return Err(invalid(
                "Select a header, at least one data row and a filter value.",
            ));
        }
        let sheet = &self.wb.sheets[index];
        if sheet.tables.iter().any(|table| {
            table.range.start_row <= range.end_row
                && table.range.end_row >= range.start_row
                && table.range.start_col <= range.end_col
                && table.range.end_col >= range.start_col
        }) {
            return Err(invalid("Use the table filter for this range."));
        }
        let mut filter = sheet
            .auto_filter
            .clone()
            .unwrap_or_else(|| AutoFilter::new(range));
        if filter.is_preserved() || filter.range != range {
            return Err(invalid("Clear the current filter first."));
        }
        filter
            .columns
            .insert(column - range.start_col, FilterRule::Values(values));
        if (range.end_row - range.start_row) as usize > MAX_RANGE_EDIT_CELLS / filter.columns.len()
        {
            return Err(JadawelError::SecurityLimit(
                "Filter exceeds the range limit.".into(),
            ));
        }
        let hidden = (range.start_row + 1..=range.end_row)
            .filter(|&row| !filter.matches(&self.wb, sheet, row))
            .collect::<Vec<_>>();
        self.push_undo_checkpoint();
        let sheet = &mut self.wb.sheets[index];
        restore_rows(sheet);
        sheet.auto_filter = Some(filter);
        for row in hidden {
            if !sheet.is_row_hidden(row) {
                sheet.rows.entry(row).or_default().hidden = true;
                sheet.filter_hidden_rows.insert(row);
            }
        }
        Ok(())
    }

    pub fn clear_filter(&mut self, index: usize) -> Result<()> {
        self.ensure_editable()?;
        self.check_coords(index, 0, 0)?;
        if self.wb.sheets[index].auto_filter.is_some() {
            self.push_undo_checkpoint();
            let sheet = &mut self.wb.sheets[index];
            restore_rows(sheet);
            sheet.auto_filter = None;
        }
        Ok(())
    }

    /// Stable, whole-row permutation. Column bounds are intentionally absent.
    /// Dates (including Hijri-formatted dates) are sorted by their serial value.
    pub fn sort_rows(
        &mut self,
        index: usize,
        first: u32,
        last: u32,
        key: u32,
        descending: bool,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(index, first, key)?;
        self.check_coords(index, last, key)?;
        if first >= last || (last - first) as usize >= MAX_RANGE_EDIT_CELLS {
            return Err(invalid(
                "Select at least two data rows within the range limit.",
            ));
        }
        let sheet = &self.wb.sheets[index];
        let overlaps = |range: &MergedRange| range.start_row <= last && range.end_row >= first;
        if sheet.auto_filter.as_ref().is_some_and(|f| {
            overlaps(&f.range)
                && (f.is_preserved() || first != f.range.start_row + 1 || last != f.range.end_row)
        }) {
            return Err(invalid("Clear the current filter first."));
        }
        if sheet.tables.iter().any(|table| {
            overlaps(&table.range)
                && (!table.is_data_row(first)
                    || !table.is_data_row(last)
                    || table
                        .autofilter
                        .as_ref()
                        .is_some_and(|f| f.raw_inner_xml.is_some()))
        }) {
            return Err(invalid(
                "Sorting would move a table header, total or filtered row.",
            ));
        }
        if sheet.merged_cells.iter().any(overlaps)
            || sheet
                .cells
                .values()
                .any(|c| c.array_range.as_ref().is_some_and(overlaps))
            || sheet
                .hidden_row_ranges
                .iter()
                .any(|&(a, b)| a <= last && b >= first)
        {
            return Err(invalid(
                "Cannot sort merged cells, array formulas or hidden row runs.",
            ));
        }
        let collator = Collator::try_new(locale!("ar").into(), Default::default())
            .map_err(|_| invalid("Arabic collation is unavailable."))?;
        let mut order = (first..=last)
            .map(|row| {
                let key = match sheet.get_cell(row, key).map(|c| &c.value) {
                    None | Some(CellValue::Empty) => Key::Blank,
                    Some(CellValue::Number(n)) => Key::Number(*n),
                    Some(v) => Key::Text(v.to_plain_string()),
                };
                (row, key)
            })
            .collect::<Vec<_>>();
        use std::cmp::Ordering::*;
        order.sort_by(|(_, a), (_, b)| {
            let cmp = match (a, b) {
                (Key::Blank, Key::Blank) => return Equal,
                (Key::Blank, _) => return Greater,
                (_, Key::Blank) => return Less,
                (Key::Number(x), Key::Number(y)) => x.total_cmp(y),
                (Key::Number(_), _) => Less,
                (_, Key::Number(_)) => Greater,
                (Key::Text(x), Key::Text(y)) => collator.compare(x, y),
            };
            if descending {
                cmp.reverse()
            } else {
                cmp
            }
        });
        let mut destinations = vec![0; order.len()];
        for (offset, (old, _)) in order.into_iter().enumerate() {
            destinations[(old - first) as usize] = first + offset as u32;
        }
        let map = |row: u32| {
            if (first..=last).contains(&row) {
                destinations[(row - first) as usize]
            } else {
                row
            }
        };
        self.run_recalc_transaction(ArrayBudgetProjection::None, |wb| {
            let sheet = &mut wb.sheets[index];
            let old = std::mem::take(&mut sheet.cells);
            for ((row, col), mut cell) in old {
                let to = map(row);
                if row != to {
                    if let Some(f) = &cell.formula {
                        cell.formula = Some(
                            shift_formula_relative(f, i64::from(to) - i64::from(row), 0).into(),
                        )
                    }
                }
                sheet.cells.insert((to, col), cell);
            }
            sheet.rows = std::mem::take(&mut sheet.rows)
                .into_iter()
                .map(|(row, spec)| (map(row), spec))
                .collect();
            sheet.filter_hidden_rows = std::mem::take(&mut sheet.filter_hidden_rows)
                .into_iter()
                .map(map)
                .collect();
            recompute_sheet_extents(sheet);
        })
    }
}

enum Key {
    Number(f64),
    Text(String),
    Blank,
}

fn restore_rows(sheet: &mut Sheet) {
    for row in std::mem::take(&mut sheet.filter_hidden_rows) {
        if let Some(spec) = sheet.rows.get_mut(&row) {
            spec.hidden = false;
            if *spec == Default::default() {
                sheet.rows.remove(&row);
            }
        }
    }
}
