// SPDX-License-Identifier: MPL-2.0
//! The name box: go to a cell, a name, a table or a sheet.
use super::*;
use crate::Places;
use jadawel_core::model::MergedRange;
use jadawel_core::{find_place, named_places, search_key, shown_part, NoPlace};

const UNKNOWN: &str = "There is no cell, name, table or sheet called that.";
const NOT_CELLS: &str = "This name does not stand for cells.";
const HIDDEN_SHEET: &str = "This is on a hidden sheet. Show the sheet first.";
const HIDDEN_CELLS: &str = "This is in hidden rows or columns.";
const SEVERAL: &str = "Only one area of cells can be selected at a time.";

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        UNKNOWN => "لا توجد خلية ولا اسم ولا جدول ولا ورقة بهذا الاسم.",
        NOT_CELLS => "هذا الاسم لا يدل على خلايا.",
        HIDDEN_SHEET => "المكان في ورقة مخفية. أظهر الورقة أولًا.",
        HIDDEN_CELLS => "المكان في صفوف أو أعمدة مخفية.",
        SEVERAL => "يمكن تحديد نطاق واحد فقط في كل مرة.",
        _ => return None,
    })
}

/// A name, how it is searched for, and where it leads.
struct Named {
    name: SharedString,
    key: String,
    place: jadawel_core::Place,
}

/// The names of the workbook as it was then, seen from this sheet.
pub(super) struct Names {
    revision: u64,
    sheet: usize,
    all: Vec<Named>,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let places = win.global::<Places>();
    let weak = win.as_weak();
    let model = editor.clone();
    places.on_refresh(move |typed| {
        let Some(w) = weak.upgrade() else { return };
        let mut e = model.borrow_mut();
        let typed = search_key(&typed);
        let typed = typed.trim();
        let names = e.names().iter().filter(|name| name.key.contains(typed));
        let names: Vec<SharedString> = names.map(|name| name.name.clone()).collect();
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
        let result = e.commit_here(&w).and_then(|()| e.go_to(&typed));
        e.finish(&w, result)
    });
}

impl Editor {
    fn go_to(&mut self, typed: &str) -> Result<()> {
        let place = find_place(self.session.workbook(), self.sheet, typed);
        let place = place.map_err(|why| {
            invalid(match why {
                NoPlace::Unknown => UNKNOWN,
                NoPlace::NotCells => NOT_CELLS,
                NoPlace::Hidden => HIDDEN_SHEET,
                NoPlace::Several => SEVERAL,
            })
        })?;
        let mut selection = None;
        if let Some(cells) = place.cells {
            let sheet = &self.session.workbook().sheets[place.sheet];
            // Hidden cells at the edges are left out. Otherwise the ones next to them would
            // be selected, which are not part of it.
            let first = (cells.start_row, cells.start_col);
            let is_one = first == (cells.end_row, cells.end_col);
            let merged = sheet.merged_range_at(first.0, first.1);
            let area = merged.filter(|_| is_one).unwrap_or(cells);
            let shown = shown_part(sheet, area).ok_or_else(|| invalid(HIDDEN_CELLS))?;
            let shown = if is_one { cells } else { shown };
            // From the first cell on, as when somebody drags to it.
            selection = Some(SelectionRange {
                anchor_row: shown.end_row,
                anchor_col: shown.end_col,
                focus_row: shown.start_row,
                focus_col: shown.start_col,
            });
        }
        self.sheet = place.sheet;
        if selection.is_some() {
            self.viewport.selection = selection;
        }
        self.lay_out();
        self.reveal();
        Ok(())
    }

    /// The names of the workbook. They are read again only after a change.
    fn names(&mut self) -> &[Named] {
        let (revision, sheet) = (self.session.revision(), self.sheet);
        let known = self.names.take();
        let known = known.filter(|names| (names.revision, names.sheet) == (revision, sheet));
        let names = known.unwrap_or_else(|| {
            let all = named_places(self.session.workbook(), sheet);
            let all = all.into_iter().map(|(name, place)| Named {
                key: search_key(&name),
                name: name.into(),
                place,
            });
            Names {
                revision,
                sheet,
                all: all.collect(),
            }
        });
        &self.names.insert(names).all
    }

    /// The name box shows the name of the selected cells, if they have one.
    pub(super) fn sync_name(&mut self, w: &Window) {
        let name = self.viewport.selection.and_then(|_| {
            let (r1, c1, r2, c2) = self.selected_cells();
            let merged = self.layout.merged_range_at(r1, c1);
            let merged = merged.filter(|_| (r1, c1) == (r2, c2));
            let area = merged.unwrap_or(MergedRange::clamped(r1, c1, r2, c2));
            let sheet = self.sheet;
            let mut names = self.names().iter();
            // A name can also be that of only the first cell of a merged one.
            let first = MergedRange::clamped(r1, c1, r1, c1);
            let found = names.find(|name| {
                let cells = name.place.cells;
                let is_it = cells == Some(area) || merged.is_some() && cells == Some(first);
                name.place.sheet == sheet && is_it
            });
            found.map(|name| name.name.clone())
        });
        w.set_place_name(name.unwrap_or_default());
    }
}
