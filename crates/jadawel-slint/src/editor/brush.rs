// SPDX-License-Identifier: MPL-2.0
//! Copy the formatting of cells, and give it to the cells that are selected next.
use super::*;
use jadawel_core::edit::{PAINT_SIZE_MESSAGE, PAINT_SPACE_MESSAGE, PAINT_WHOLE_MESSAGE};
use jadawel_core::formula::{reference_on_sheet, reference_text};
use jadawel_core::model::MergedRange;
use jadawel_core::CellLook;

const MERGES_LEFT: (&str, &str) = (
    "Some cells were not merged, because that would hide what is in them.",
    "لم تُدمج بعض الخلايا، لأن الدمج يخفي ما فيها.",
);

const TOO_MANY_MERGES: (&str, &str) = (
    "The cells were not merged, because there would be too many merged cells.",
    "لم تُدمج الخلايا، لأن عدد الخلايا المدمجة سيصبح أكبر من اللازم.",
);

/// The formatting that the next cells get.
pub(super) struct Brush {
    look: CellLook,
    sheet: usize,
    range: MergedRange,
    /// Of the workbook. After another change the frame would be around the wrong cells.
    revision: u64,
    /// It stays on after it was used.
    is_kept: bool,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_use_brush(move |what| {
        let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let mut painted = None;
        let result = match what.as_str() {
            "apply" => e.use_brush(&w).map(|range| painted = range),
            "stop" => {
                e.brush = None;
                Ok(())
            }
            _ => e.press_brush(&w),
        };
        let worked = e.finish(&w, result);
        // The next change of the window clears it.
        w.set_brush_done(painted.map(reference_text).unwrap_or_default().into());
        worked
    });
}

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        PAINT_WHOLE_MESSAGE => "لا يناسب تنسيق هذه الخلايا صفوفًا أو أعمدة كاملة. حدد خلايا بدلًا منها.",
        PAINT_SPACE_MESSAGE => "لا يوجد مكان كافٍ هنا للتنسيق المنسوخ.",
        PAINT_SIZE_MESSAGE => "الخلايا المحددة أكثر من أن يُنسخ تنسيقها.",
        _ => return None,
    })
}

impl Editor {
    /// Once: for the next cells. Twice: until it ends. Then off again.
    fn press_brush(&mut self, w: &Window) -> Result<()> {
        self.commit_here(w)?;
        if let Some(brush) = &mut self.brush {
            if brush.revision == self.session.revision() {
                if brush.is_kept {
                    self.brush = None;
                } else {
                    brush.is_kept = true;
                }
                return Ok(());
            }
        }
        self.session.ensure_editable()?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        self.one_area()?;
        let mut range = self.brush_area();
        if self.whole(true).is_some() {
            (range.start_row, range.end_row) = (0, MAX_EXCEL_ROWS - 1);
        }
        if self.whole(false).is_some() {
            (range.start_col, range.end_col) = (0, MAX_EXCEL_COLS - 1);
        }
        self.brush = Some(Brush {
            look: CellLook::of(self.session.workbook(), self.sheet, range)?,
            sheet: self.sheet,
            range,
            revision: self.session.revision(),
            is_kept: false,
        });
        Ok(())
    }

    /// The selected cells. One merged cell is all of the cells it covers, so that it is
    /// copied as a merged one, and all of it gets the formatting.
    fn brush_area(&self) -> MergedRange {
        let (r1, c1, r2, c2) = self.selected_cells();
        let area = MergedRange::clamped(r1, c1, r2, c2);
        let merged = self.layout.merged_range_at(r1, c1);
        merged.filter(|_| (r1, c1) == (r2, c2)).unwrap_or(area)
    }

    /// Returns the cells that got the formatting.
    fn use_brush(&mut self, w: &Window) -> Result<Option<MergedRange>> {
        self.commit_here(w)?;
        self.one_area()?;
        let revision = self.session.revision();
        let Some(brush) = self.brush.take_if(|brush| brush.revision == revision) else {
            return Ok(None);
        };
        let before = self.place();
        let selection = self.brush_area();
        let report = match self.session.paint(self.sheet, selection, &brush.look) {
            Ok(report) => report,
            Err(error) => {
                // Other cells may do.
                self.brush = Some(brush);
                return Err(error);
            }
        };
        let range = report.range;
        self.viewport.selection = Some(SelectionRange {
            anchor_row: range.end_row,
            anchor_col: range.end_col,
            focus_row: range.start_row,
            focus_col: range.start_col,
        });
        self.normalize_selection();
        self.remember_place(before);
        if brush.is_kept {
            self.brush = Some(Brush {
                revision: self.session.revision(),
                ..brush
            });
        }
        self.lay_out();
        let notices = [
            (report.merges_left > 0).then_some(MERGES_LEFT),
            report.too_many_merges.then_some(TOO_MANY_MERGES),
            (report.rules_left > 0).then_some(RULES_LEFT),
            report.rules_kept.then_some(RULES_KEPT),
        ];
        let notices = notices.into_iter().flatten();
        let notices = notices.map(|(en, ar)| if w.get_ui_rtl() { ar } else { en });
        let notices: Vec<&str> = notices.collect();
        if !notices.is_empty() {
            self.notice = Some(notices.join(" "));
        }
        Ok(Some(range))
    }

    /// Mark the cells that the formatting is from, and say so in the status bar.
    pub(super) fn sync_brush(&mut self, w: &Window) {
        let revision = self.session.revision();
        let brush = self.brush.take_if(|brush| brush.revision == revision);
        self.viewport.pointed = brush
            .as_ref()
            .filter(|brush| brush.sheet == self.sheet)
            .map(|brush| brush.range);
        let cells = brush.as_ref().map(|brush| {
            if brush.sheet == self.sheet {
                return reference_text(brush.range);
            }
            // The number of its sheet is still right, because nothing changed.
            let name = &self.session.workbook().sheets[brush.sheet].name;
            reference_on_sheet(name, brush.range)
        });
        w.set_brush_done("".into());
        w.set_brush_cells(cells.unwrap_or_default().into());
        w.set_brush_kept(brush.as_ref().is_some_and(|brush| brush.is_kept));
        self.brush = brush;
    }
}
