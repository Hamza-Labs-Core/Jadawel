// SPDX-License-Identifier: MPL-2.0
//! Sparse edits within a band of rows or columns.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClearKind {
    All,
    Contents,
    Formats,
    Comments,
    Hyperlinks,
}

fn refuse(reason: &str) -> JadawelError {
    JadawelError::MalformedContent(reason.into())
}

impl EditSession {
    pub fn clear_selected(
        &mut self,
        index: usize,
        areas: &[MergedRange],
        kind: ClearKind,
    ) -> Result<()> {
        use ClearKind::*;
        if kind == Contents {
            return self.clear_areas(index, areas);
        }
        self.ensure_editable()?;
        self.require_unprotected(index)?;
        for a in areas {
            self.check_coords(index, a.start_row, a.start_col)?;
            self.check_coords(index, a.end_row, a.end_col)?;
            self.check_pivot(&self.wb.sheets[index], *a)?;
        }
        // Use the same visible records for contents, rules and imported notes.
        let sheet = &self.wb.sheets[index];
        let mut visible = Vec::new();
        if sheet.auto_filter.is_some()
            || sheet.table_filter_active
            || !sheet.filter_hidden_rows.is_empty()
        {
            for &area in areas {
                let mut first = area.start_row;
                for row in area.start_row..=area.end_row {
                    if sheet.filtered_out(row) {
                        if first < row {
                            visible.push(MergedRange {
                                start_row: first,
                                end_row: row - 1,
                                ..area
                            });
                        }
                        first = row + 1;
                    }
                }
                if first <= area.end_row {
                    visible.push(MergedRange {
                        start_row: first,
                        ..area
                    });
                }
            }
        } else {
            visible.extend_from_slice(areas);
        }
        let areas = visible.as_slice();
        if areas.is_empty() {
            return Ok(());
        }
        if kind == All {
            self.check_content_edits(index, areas)?;
        }
        // Prepare both rule families before changing cells. If the undo budget is
        // exceeded, confirmation must apply every part of Clear All together.
        use crate::keep::{self, Family};
        let mut rules = Vec::new();
        for family in [Family::Formats, Family::Entries] {
            if kind == All || (kind == Formats && family == Family::Formats) {
                let old = keep::alone_of(&self.wb, index, family);
                let new = keep::clear_of(&old, areas, &[], family)
                    .map_err(|()| refuse(crate::rules::CLEAR_MESSAGE))?;
                if new != old {
                    rules.push((family, new));
                }
            }
        }
        let old_results = if kind == All {
            self.results_of_cleared(index, areas)?
        } else {
            Default::default()
        };
        self.edit_cells(ArrayBudgetProjection::None, |wb| {
            if kind == All {
                old_results.take_away(wb);
                clear_cells(wb, index, areas);
            }
            for (family, xml) in rules {
                keep::set_of(wb, index, xml, family);
            }
            let sheet = &mut wb.sheets[index];
            let selected = |r, c| areas.iter().any(|a| a.contains(r, c));
            for (&(r, c), cell) in &mut sheet.cells {
                if selected(r, c) {
                    if matches!(kind, All | Formats) {
                        cell.style_id = 0;
                    }
                    if matches!(kind, All | Hyperlinks) {
                        cell.hyperlink = None;
                    }
                }
            }
            if matches!(kind, All | Comments) {
                sheet.comments.retain(|&(r, c), _| !selected(r, c));
                sheet.note_authors.retain(|&(r, c), _| !selected(r, c));
                sheet.threads.retain(|&(r, c), _| !selected(r, c));
                if sheet.has_comments {
                    let step = Step::ClearNotes {
                        sheet: sheet.name.clone(),
                        areas: areas.to_vec(),
                    };
                    wb.record(step);
                }
            }
        })
        .map(drop)
    }

    /// Sideways always advances column indices on insertion, even on RTL sheets.
    pub fn shift_cells(
        &mut self,
        index: usize,
        area: MergedRange,
        rows: bool,
        delete: bool,
    ) -> Result<RecalcReport> {
        self.ensure_editable()?;
        self.check_coords(index, area.start_row, area.start_col)?;
        self.check_coords(index, area.end_row, area.end_col)?;
        self.require_unprotected(index)?;
        let sheet = &self.wb.sheets[index];
        if area.start_row > area.end_row || area.start_col > area.end_col {
            return Err(refuse("Select a range."));
        }
        let (at, last, limit) = if rows {
            (area.start_row, area.end_row, MAX_EXCEL_ROWS)
        } else {
            (area.start_col, area.end_col, MAX_EXCEL_COLS)
        };
        let count = last - at + 1;
        let delta = if delete {
            -i64::from(count)
        } else {
            i64::from(count)
        };
        let band = if rows {
            MergedRange {
                end_row: limit - 1,
                ..area
            }
        } else {
            MergedRange {
                end_col: limit - 1,
                ..area
            }
        };
        self.check_pivot(sheet, band)?;
        let overflow = || refuse("The shift would push cells past the edge of the sheet.");
        let fits =
            |r, c| delete || !band.contains(r, c) || (if rows { r } else { c }) < limit - count;
        let check = |block: MergedRange, reason: &str| -> Result<()> {
            if !ranges_intersect(block, band) {
                return Ok(());
            }
            if !holds(band, block)
                || (delete && ranges_intersect(block, area) && !holds(area, block))
            {
                return Err(refuse(reason));
            }
            if !fits(block.end_row, block.end_col) {
                return Err(overflow());
            }
            Ok(())
        };
        check_opaque_table_collision(sheet, |op| {
            op.range_hint.is_none_or(|r| ranges_intersect(r, band))
        })?;
        if sheet
            .auto_filter
            .as_ref()
            .is_some_and(|a| ranges_intersect(a.range, band))
        {
            return Err(refuse("Clear the current filter first."));
        }
        for &r in &sheet.merged_cells {
            check(r, "The shift would split a merged cell.")?;
        }
        for tbl in &sheet.tables {
            if delete && ranges_intersect(tbl.range, area) {
                return Err(refuse("The shift would change part of a table."));
            }
            check(tbl.range, "The shift would change part of a table.")?;
        }
        for (&pos, cell) in sheet.cells.busy() {
            let block = match (&cell.spill, cell.array_range) {
                (Some(_), Some(range)) => Some(spill::claimed(pos, range)),
                (Some(spill), None) => Some(spill.range(pos)),
                (None, range) => range,
            };
            if let Some(r) = block {
                check(r, "The shift would split an array formula or spill.")?;
            }
        }
        if !delete
            && (sheet
                .cells
                .keys()
                .chain(sheet.controls.keys())
                .chain(
                    sheet
                        .scenarios
                        .iter()
                        .flat_map(|s| s.inputs.iter().map(|(at, _)| at)),
                )
                .any(|&(r, c)| !fits(r, c))
                || (sheet.has_comments
                    && self.wb.annotations(sheet).keys().any(|&(r, c)| !fits(r, c))))
        {
            return Err(overflow());
        }
        let name = sheet.name.clone();
        let step = Step::Cells {
            sheet: name.clone(),
            area,
            rows,
            delete,
        };
        let pass = self.filter_pass(Pass::AFTER_EDIT);
        self.edit_cells(ArrayBudgetProjection::None, |wb| {
            let follow = |r: MergedRange| match step.reference(&name, r) {
                Moved::Stays(r) => Some(r),
                _ => None,
            };
            let place = |(r, c)| {
                follow(MergedRange::clamped(r, c, r, c)).map(|a| (a.start_row, a.start_col))
            };
            let sheet = &mut wb.sheets[index];
            sheet.moved = true;
            sheet.remap_scenarios(place);
            spill::mend_ranges(sheet);
            sheet.cells = std::mem::take(&mut sheet.cells)
                .into_iter()
                .filter_map(|(pos, mut cell)| {
                    let to = place(pos)?;
                    cell.array_range = cell.array_range.and_then(follow);
                    Some((to, cell))
                })
                .collect();
            recompute_sheet_extents(sheet);
            sheet.comments = std::mem::take(&mut sheet.comments)
                .into_iter()
                .filter_map(|(p, v)| Some((place(p)?, v)))
                .collect();
            sheet.note_authors = std::mem::take(&mut sheet.note_authors)
                .into_iter()
                .filter_map(|(p, v)| Some((place(p)?, v)))
                .collect();
            sheet.threads = std::mem::take(&mut sheet.threads)
                .into_iter()
                .filter_map(|(p, v)| Some((place(p)?, v)))
                .collect();
            sheet.controls = std::mem::take(&mut sheet.controls)
                .into_iter()
                .filter_map(|(p, v)| Some((place(p)?, v)))
                .collect();
            sheet.merged_cells = sheet
                .merged_cells
                .iter()
                .copied()
                .filter_map(follow)
                .collect();
            for table in &mut sheet.tables {
                if !holds(band, table.range) {
                    continue;
                }
                table.range = follow(table.range).expect("checked table");
                table.dirty = true;
                let ns = table
                    .autofilter
                    .as_ref()
                    .map(|a| a.inherited_namespaces.clone())
                    .unwrap_or_default();
                if let Some(af) = &mut table.autofilter {
                    af.range = follow(af.range).expect("checked filter");
                    remap_autofilter_xml(af, None, rows.then_some((at, delta)));
                    if !rows {
                        shift_autofilter_nested_sort(af, ShiftAxis::Col, at, delta);
                    }
                }
                if let Some(xml) = table.sort_state_xml.take() {
                    table.sort_state_xml = shift_sort_state_xml(
                        &xml,
                        &ns,
                        if rows { ShiftAxis::Row } else { ShiftAxis::Col },
                        at,
                        delta,
                    );
                }
            }
            rewrite_every_formula(wb, |f, home| {
                map_references(f, [home, home], &name, &|sheet, r| step.reference(sheet, r))
            });
            wb.record(step);
            sort_filter::refresh_visibility(wb, index, pass);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Hyperlink;

    #[test]
    fn sideways_moves_links_styles_and_notes_on_both_sheets() {
        for rtl in [false, true] {
            let mut s = EditSession::new_blank(rtl);
            let area = MergedRange::clamped(0, 0, 0, 0);
            s.set_cell_input(0, 0, 0, "42").unwrap();
            s.set_range_style(
                0,
                0,
                0,
                0,
                0,
                &StylePatch {
                    bold: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
            let sh = &mut s.wb.sheets[0];
            sh.comments.insert((0, 0), "note".into());
            sh.has_comments = true;
            sh.cells.get_mut(&(0, 0)).unwrap().hyperlink = Some(Arc::new(Hyperlink {
                target: "A1".into(),
                display: None,
                tooltip: None,
                is_external: false,
            }));
            s.shift_cells(0, area, false, false).unwrap();
            let cell = &s.wb.sheets[0].cells[&(0, 1)];
            assert_eq!(cell.hyperlink.as_ref().unwrap().target.as_ref(), "B1");
            assert_ne!(cell.style_id, 0);
            assert_eq!(s.wb.cell_comment(0, 0, 1).as_deref(), Some("note"));
            s.shift_cells(0, area, false, true).unwrap();
            for kind in [
                ClearKind::Comments,
                ClearKind::Hyperlinks,
                ClearKind::Contents,
                ClearKind::Formats,
                ClearKind::All,
            ] {
                s.clear_selected(0, &[area], kind).unwrap();
                let all = kind == ClearKind::All;
                let cell = &s.wb.sheets[0].cells[&(0, 0)];
                assert_eq!(
                    cell.hyperlink.is_none(),
                    all || kind == ClearKind::Hyperlinks
                );
                assert_eq!(cell.style_id == 0, all || kind == ClearKind::Formats);
                assert_eq!(
                    cell.value == CellValue::Empty,
                    all || kind == ClearKind::Contents
                );
                assert_eq!(
                    s.wb.cell_comment(0, 0, 0).is_none(),
                    all || kind == ClearKind::Comments
                );
                assert!(s.undo());
                assert!(s.redo());
                assert!(s.undo());
                assert!(s.wb.sheets[0].cells[&(0, 0)].hyperlink.is_some());
            }
        }
    }

    #[test]
    fn shift_and_clear_only_charge_changed_cells_to_history() {
        let mut s = EditSession::new_blank(false);
        let one = MergedRange::clamped(0, 0, 0, 0);
        s.set_cell_input(0, 0, 0, "42").unwrap();
        s.wb.sheets[0].set_cell(
            0,
            1,
            Cell {
                value: CellValue::text("x".repeat(MAX_HISTORY_BYTES)),
                ..Cell::default()
            },
        );
        s.shift_cells(0, one, true, false).unwrap();
        let moved = MergedRange::clamped(1, 0, 1, 0);
        s.clear_selected(0, &[moved], ClearKind::All).unwrap();
        assert!(s.undo());
        assert_eq!(s.wb.sheets[0].cells[&(1, 0)].value.to_plain_string(), "42");
        assert!(s.undo());
        assert_eq!(s.wb.sheets[0].cells[&(0, 0)].value.to_plain_string(), "42");
        assert!(s.redo());
        assert!(s.redo());
        assert!(!s.wb.sheets[0].cells.contains_key(&(1, 0)));
    }

    #[test]
    fn split_objects_protection_and_overflow_are_atomic() {
        let mut s = EditSession::new_blank(false);
        let one = MergedRange::clamped(0, 0, 0, 0);
        let both = MergedRange::clamped(0, 0, 0, 1);
        s.merge_cells(0, 1, 0, 1, 1).unwrap();
        let before = s.revision();
        assert!(s
            .shift_cells(0, one, true, false)
            .unwrap_err()
            .to_string()
            .contains("merged"));
        assert_eq!(before, s.revision());
        s.shift_cells(0, both, true, false).unwrap();
        assert_eq!(s.wb.sheets[0].merged_cells[0].start_row, 2);
        s.wb.sheets[0].protected = true;
        assert!(s.shift_cells(0, both, true, true).is_err());
        let mut s = EditSession::new_blank(false);
        s.set_cell_input(0, 0, MAX_EXCEL_COLS - 1, "1").unwrap();
        assert!(s
            .shift_cells(0, one, false, false)
            .unwrap_err()
            .to_string()
            .contains("edge"));
        s.set_cell_input(0, 0, 0, "=SEQUENCE(2,2)").unwrap();
        assert!(s
            .shift_cells(0, one, true, false)
            .unwrap_err()
            .to_string()
            .contains("array"));
        let mut s = EditSession::new_blank(false);
        s.create_table(0, 1, 0, 2, 1, crate::table::TableCreateOptions::default())
            .unwrap();
        assert!(s
            .shift_cells(0, one, true, false)
            .unwrap_err()
            .to_string()
            .contains("table"));
        s.shift_cells(0, both, true, false).unwrap();
        assert_eq!(s.wb.sheets[0].tables[0].range.start_row, 2);
    }
}
