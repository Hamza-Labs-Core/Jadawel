// SPDX-License-Identifier: MPL-2.0
//! The button that adds up the numbers above or beside a cell, or those that are selected.
use super::*;
use crate::FormulaHelp;
use jadawel_core::edit::{
    auto_sum, AutoSum, DATES_MESSAGE, HAS_TOTALS_MESSAGE, HIDDEN_TOTALS_MESSAGE, IN_TABLE_MESSAGE,
    NO_NUMBERS_MESSAGE, PARTLY_TABLE_MESSAGE, TOO_MANY_TOTALS_MESSAGE, TOTAL_SPACE_MESSAGE,
};
use jadawel_core::model::MergedRange;

/// What the button returns when no formula is open.
const DONE: i32 = -1;
const REFUSED: i32 = -2;

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        NO_NUMBERS_MESSAGE => "لا توجد هنا أرقام لجمعها.",
        TOTAL_SPACE_MESSAGE => "خلايا المجاميع ليست فارغة.",
        HAS_TOTALS_MESSAGE => "في هذه الخلايا مجاميع بالفعل. حدّد الأرقام وحدها.",
        TOO_MANY_TOTALS_MESSAGE => {
            "الخلايا المحددة كثيرة جدًا. يجمع الجمع التلقائي حتى 250,000 خلية دفعة واحدة."
        }
        DATES_MESSAGE => "بين الأرقام تواريخ. حدّد الأرقام التي تُجمع معًا فقط.",
        PARTLY_TABLE_MESSAGE => "التحديد يتجاوز الجدول. حدّد خلايا الجدول وحدها.",
        IN_TABLE_MESSAGE => "لا يوضع المجموع بين صفوف الجدول. مكانه صف الإجمالي.",
        HIDDEN_TOTALS_MESSAGE => "خلايا المجاميع مخفية. أظهرها أولًا.",
        _ => return None,
    })
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.global::<FormulaHelp>().on_auto_sum(move || {
        let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) else {
            return REFUSED;
        };
        let mut e = model.borrow_mut();
        let result = e.add_up(&w);
        let open = result.as_ref().ok().cloned().flatten();
        if !e.finish(&w, result.map(drop)) {
            return REFUSED;
        }
        open.map_or(DONE, |(start, cells)| e.open_sum(&w, &start, cells))
    });
}

impl Editor {
    /// Write the totals. For a single cell, return the formula that is to be looked at first:
    /// its start, and the cells in it.
    fn add_up(&mut self, w: &Window) -> Result<Option<(String, Option<MergedRange>)>> {
        self.commit_here(w)?;
        self.session.ensure_editable()?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        self.one_area()?;
        self.stop_adding();
        let (top, left, bottom, right) = self.selected_cells();
        let area = MergedRange::clamped(top, left, bottom, right);
        let (before, sheet) = (self.place(), self.sheet);
        match auto_sum(self.session.workbook(), sheet, area)? {
            AutoSum::Open { start, cells } => {
                self.reveal();
                return Ok(Some((start, cells)));
            }
            AutoSum::Fill(totals) => self.session.write_totals(sheet, &totals)?,
            AutoSum::TableTotal { table, columns } => {
                let label = if self.current().right_to_left {
                    "الإجمالي"
                } else {
                    "Total"
                };
                self.session.add_total_row(sheet, table, &columns, label)?;
            }
        }
        self.lay_out();
        self.remember_place(before);
        Ok(None)
    }

    /// The formula in the cell, with its cells marked, so that the arrows and the mouse can
    /// pick others. Returns where the caret goes.
    fn open_sum(&mut self, w: &Window, start: &str, cells: Option<MergedRange>) -> i32 {
        let draft = format!("={start})");
        let at = start.len() + 1;
        w.set_writes_formula(true);
        self.adds_up = true;
        match cells {
            Some(area) => self.pick_area(w, &draft, at, area),
            None => {
                w.set_draft(draft.into());
                at as i32
            }
        }
    }
}
