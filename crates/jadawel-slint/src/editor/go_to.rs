// SPDX-License-Identifier: MPL-2.0
//! The name box: go to a cell, a name, a table or a sheet.
use super::*;
use crate::Places;
use jadawel_core::{find_place, named_places, NoPlace};

const UNKNOWN: &str = "There is no cell, name, table or sheet called that.";
const NOT_CELLS: &str = "This name does not stand for cells.";
const HIDDEN_SHEET: &str = "This is on a hidden sheet. Show the sheet first.";
const HIDDEN_CELL: (&str, &str) = (
    "This cell is in a hidden row or column.",
    "هذه الخلية في صف مخفي أو عمود مخفي.",
);
/// More names than anybody reads. Typing narrows them down.
const MOST_NAMES: usize = 200;

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        UNKNOWN => "لا توجد خلية ولا اسم ولا جدول ولا ورقة بهذا الاسم.",
        NOT_CELLS => "هذا الاسم لا يدل على خلايا.",
        HIDDEN_SHEET => "المكان في ورقة مخفية. أظهر الورقة أولًا.",
        _ => return None,
    })
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let places = win.global::<Places>();
    let weak = win.as_weak();
    let model = editor.clone();
    places.on_refresh(move |typed| {
        let Some(w) = weak.upgrade() else { return };
        let e = model.borrow();
        let typed = typed.trim().to_lowercase();
        let names = named_places(e.session.workbook(), e.sheet);
        let names = names
            .into_iter()
            .filter(|name| name.to_lowercase().contains(&typed));
        let names: Vec<SharedString> = names.take(MOST_NAMES).map(Into::into).collect();
        w.global::<Places>()
            .set_names(ModelRc::from(Rc::new(VecModel::from(names))));
    });
    let weak = win.as_weak();
    let model = editor.clone();
    places.on_go(move |typed| {
        let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|()| e.go_to(&w, &typed));
        e.finish(&w, result)
    });
}

impl Editor {
    fn go_to(&mut self, w: &Window, typed: &str) -> Result<()> {
        let place = find_place(self.session.workbook(), self.sheet, typed);
        let place = place.map_err(|why| {
            invalid(match why {
                NoPlace::Unknown => UNKNOWN,
                NoPlace::NotCells => NOT_CELLS,
                NoPlace::Hidden => HIDDEN_SHEET,
            })
        })?;
        self.sheet = place.sheet;
        if let Some(cells) = place.cells {
            // From the first cell on, as when somebody drags to it.
            self.viewport.selection = Some(SelectionRange {
                anchor_row: cells.end_row,
                anchor_col: cells.end_col,
                focus_row: cells.start_row,
                focus_col: cells.start_col,
            });
            let sheet = self.current();
            let is_one = (cells.start_row, cells.start_col) == (cells.end_row, cells.end_col);
            if is_one
                && (sheet.is_row_hidden(cells.start_row) || sheet.is_col_hidden(cells.start_col))
            {
                let (en, ar) = HIDDEN_CELL;
                self.notice = Some(if w.get_ui_rtl() { ar } else { en }.into());
            }
        }
        self.lay_out();
        self.reveal();
        Ok(())
    }
}
