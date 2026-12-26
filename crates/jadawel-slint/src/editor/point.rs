// SPDX-License-Identifier: MPL-2.0
//! The arrows and the mouse while a cell is typed: they pick the cells of a formula, or leave
//! the cell.
use super::*;
use jadawel_core::formula::{reference_on_sheet, reference_text, takes_reference};
use jadawel_core::layout::HeaderHit;
use jadawel_core::model::MergedRange;

/// The arrow goes through the text, or the click is not for the formula.
pub(super) const NOT_HERE: i32 = -1;
/// The text is complete and the arrow leaves the cell.
const LEAVE: i32 = -2;
/// The formula is not finished, so the arrow goes through the text and stores nothing.
const UNFINISHED: i32 = -3;

/// Cells that were picked for the formula and can still be changed with the next key.
pub(super) struct Pick {
    /// The formula with them. Anything typed after it ends the picking.
    pub(super) draft: SharedString,
    /// Where they are in it, in bytes.
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) sheet: usize,
    pub(super) cells: SelectionRange,
    /// Whole columns (`true`) or rows, picked by their headers.
    lines: Option<bool>,
    /// What has the frame: all of a merged cell.
    pub(super) marked: MergedRange,
}

/// Where the next cells go in the formula, and what is there now.
pub(super) struct Target {
    pub(super) start: usize,
    pub(super) end: usize,
    /// Nothing if they are on another sheet. The next ones still take their place.
    picked: Option<(SelectionRange, Option<bool>)>,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_point_key(move |kind, jump, extend, caret, anchor| {
        weak.upgrade().map_or(NOT_HERE, |w| {
            let mut e = model.borrow_mut();
            let result = e.point_key(&w, &kind, jump, extend, (caret, anchor));
            // Never log the draft, caret offsets, sheet names or references.
            let action = match result {
                LEAVE => "leave",
                UNFINISHED => "unfinished",
                NOT_HERE => "caret",
                _ => "point",
            };
            tracing::trace!(
                action,
                jump,
                extend,
                rtl = e.current().right_to_left,
                "arrow during entry"
            );
            result
        })
    });
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_point_at(move |x, y, extend, caret, anchor| {
        weak.upgrade().map_or(NOT_HERE, |w| {
            let mut e = model.borrow_mut();
            e.point_at(&w, (x, y), extend, (caret, anchor))
        })
    });
    win.on_has_lines(|text| text.contains('\n'));
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_end_pointing(move || {
        if let Some(w) = weak.upgrade() {
            w.set_writes_formula(w.get_draft().starts_with('='));
            let mut e = model.borrow_mut();
            if e.forget_pick(&w) {
                e.paint(&w);
            }
        }
    });
}

impl Editor {
    /// The picked cells stay in the formula, and are no longer marked.
    pub(super) fn forget_pick(&mut self, w: &Window) -> bool {
        w.set_pointed("".into());
        let Some(pick) = self.pick.take() else {
            // The frame may be around the cells of a copied format.
            return false;
        };
        self.viewport.pointed = None;
        // On another sheet than the formula's they stay selected, for the next arrow or a command.
        if self.home.is_some() && pick.sheet == self.sheet {
            self.viewport.selection = Some(pick.cells);
        }
        true
    }

    pub(super) fn target(&self, w: &Window, caret: (i32, i32)) -> Target {
        let byte = |at: i32| usize::try_from(at).unwrap_or_default();
        let (caret, anchor) = (byte(caret.0), byte(caret.1));
        let pick = self.pick.as_ref();
        match pick.filter(|p| caret == anchor && caret == p.end && w.get_draft() == p.draft) {
            Some(pick) => Target {
                start: pick.start,
                end: pick.end,
                picked: (pick.sheet == self.sheet).then_some((pick.cells, pick.lines)),
            },
            None => Target {
                start: caret.min(anchor),
                end: caret.max(anchor),
                picked: None,
            },
        }
    }

    fn can_point(&self, w: &Window) -> bool {
        !w.get_update_installing() && !w.get_read_only() && self.viewport.selection.is_some()
    }

    /// An arrow. Returns where the caret goes, or one of the answers above.
    fn point_key(
        &mut self,
        w: &Window,
        kind: &str,
        jump: bool,
        extend: bool,
        caret: (i32, i32),
    ) -> i32 {
        if !self.can_point(w) {
            return NOT_HERE;
        }
        let draft = w.get_draft();
        let target = self.target(w, caret);
        if target.picked.is_none() {
            if self.forget_pick(w) {
                self.paint(w);
            }
            if !w.get_entering() {
                return NOT_HERE;
            }
            // Between `(` and `-A1` something is finished already.
            let is_before_sign = draft
                .get(target.end..)
                .is_some_and(|rest| rest.trim_start().starts_with(['+', '-']));
            let literal = draft.starts_with('=') && self.treats_equals_as_text();
            if literal || is_before_sign || !can_stand(&draft, &target) {
                let book = self.session.workbook();
                if !literal && draft.starts_with('=') && !book.reads_as_formula(&draft) {
                    return UNFINISHED;
                }
                // Somebody who went back in the text is changing it.
                return if target.start == draft.len() {
                    LEAVE
                } else {
                    NOT_HERE
                };
            }
        }
        let (row, col) = self.active();
        let (from, lines) = target
            .picked
            .unwrap_or((SelectionRange::single(row, col), None));
        let extend = extend && target.picked.is_some();
        let cells = self.pick_with(from, |e| {
            if jump {
                e.jump(kind, extend);
                return;
            }
            let rtl = e.current().right_to_left;
            let (rows, cols) = match kind {
                "up" => (-1, 0),
                "down" => (1, 0),
                "left" => (0, if rtl { 1 } else { -1 }),
                _ => (0, if rtl { -1 } else { 1 }),
            };
            e.step(rows, cols, extend);
        });
        // At the edge of the sheet the arrow has nowhere to go.
        if cells == from {
            return target.end as i32;
        }
        self.put_pick(w, &draft, &target, cells, lines.filter(|_| extend))
    }

    /// A press on the grid, or a move with the button held, which extends.
    fn point_at(&mut self, w: &Window, at: (f32, f32), extend: bool, caret: (i32, i32)) -> i32 {
        if !self.can_point(w) {
            return NOT_HERE;
        }
        let draft = w.get_draft();
        let target = self.target(w, caret);
        if target.picked.is_none() && (!can_stand(&draft, &target) || self.treats_equals_as_text())
        {
            return NOT_HERE;
        }
        let header = self.layout.header_at(at.0, at.1, &self.viewport);
        let cell = self.layout.hit_test(at.0, at.1, &self.viewport);
        let (from, was) = target.picked.unwrap_or((self.selection(), None));
        let extend = extend && target.picked.is_some();
        // Columns or rows go on when the pointer leaves their headers.
        let was = was.filter(|_| extend);
        let (line, lines) = match (header, cell) {
            (Some(HeaderHit::Column(index)), _) => ((index, index), Some(true)),
            (Some(HeaderHit::Row(index)), _) => ((index, index), Some(false)),
            // The edges set a size, and the corner selects the sheet.
            // Neither is for a formula that is not finished.
            (Some(_), _) => return target.end as i32,
            (None, None) => return NOT_HERE,
            (None, Some(cell)) => (cell, was),
        };
        if extend && lines != was {
            // Cells do not become columns on the way over the headers.
            return target.end as i32;
        }
        let cells = self.pick_with(from, |e| match lines {
            Some(true) => e.select_lines(true, line.1, extend),
            Some(false) => e.select_lines(false, line.0, extend),
            None => e.select(line.0, line.1, extend),
        });
        if target.picked == Some((cells, lines)) {
            return target.end as i32;
        }
        self.put_pick(w, &draft, &target, cells, lines)
    }

    /// Go from these cells as the selection does, and leave the selection where it is.
    fn pick_with(&mut self, from: SelectionRange, go: impl FnOnce(&mut Self)) -> SelectionRange {
        let own = self.viewport.selection.replace(from);
        go(self);
        std::mem::replace(&mut self.viewport.selection, own).unwrap_or(from)
    }

    /// Write this area at a place in the formula, as if it was picked. Returns where the caret
    /// goes.
    pub(super) fn pick_area(
        &mut self,
        w: &Window,
        draft: &str,
        at: usize,
        area: MergedRange,
    ) -> i32 {
        let target = Target {
            start: at,
            end: at,
            picked: None,
        };
        let cells = SelectionRange {
            anchor_row: area.start_row,
            anchor_col: area.start_col,
            focus_row: area.end_row,
            focus_col: area.end_col,
        };
        self.put_pick(w, draft, &target, cells, None)
    }

    /// Write the cells in the formula and mark them.
    fn put_pick(
        &mut self,
        w: &Window,
        draft: &str,
        target: &Target,
        cells: SelectionRange,
        lines: Option<bool>,
    ) -> i32 {
        let mut area = cells.area_on(self.current());
        let mut marked = area;
        if (area.start_row, area.start_col) == (area.end_row, area.end_col) {
            // A merged cell is named by the one that holds its value, and marked as a whole.
            let merged = self
                .layout
                .merged_range_at(area.start_row, area.start_col)
                .unwrap_or(area);
            let (row, col) = (merged.start_row, merged.start_col);
            (area, marked) = (MergedRange::clamped(row, col, row, col), merged);
        }
        // Hidden cells at the end belong to whole columns and rows.
        let mut lines = lines;
        self.pick_with(cells, |e| {
            lines = lines.filter(|&column| e.whole(column).is_some());
        });
        if let Some(column) = lines {
            area = if column {
                MergedRange::clamped(0, area.start_col, MAX_EXCEL_ROWS - 1, area.end_col)
            } else {
                MergedRange::clamped(area.start_row, 0, area.end_row, MAX_EXCEL_COLS - 1)
            };
            marked = area;
        }
        let text = match self.home {
            Some(_) => {
                tracing::trace!(
                    range = area.start_row != area.end_row || area.start_col != area.end_col,
                    "picked cells on another sheet"
                );
                reference_on_sheet(&self.current().name, area)
            }
            None => reference_text(area),
        };
        let (before, after) = (&draft[..target.start], &draft[target.end..]);
        let new: SharedString = format!("{before}{text}{after}").into();
        let end = target.start + text.len();
        w.set_draft(new.clone());
        w.set_pointed(text.into());
        self.viewport.pointed = Some(marked);
        self.pick = Some(Pick {
            draft: new,
            start: target.start,
            end,
            sheet: self.sheet,
            cells,
            lines,
            marked,
        });
        self.paint(w);
        end as i32
    }
}

pub(super) fn can_stand(draft: &str, target: &Target) -> bool {
    let has_decimal_comma = crate::region::region().has_decimal_comma == Some(true);
    takes_reference(draft, target.start, target.end, has_decimal_comma)
}
