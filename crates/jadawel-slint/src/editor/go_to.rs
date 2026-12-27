// SPDX-License-Identifier: MPL-2.0
//! The name box: go to a cell, a name, a table or a sheet.
use super::*;
use crate::Places;
use jadawel_core::model::{format_cell_ref, MergedRange};
use jadawel_core::SpecialMetadata;
use jadawel_core::{
    find_places_at, named_places_at, search_key, shown_part, special_cells, NoPlace, NoSpecial,
    Special,
};

const UNKNOWN: &str = "There is no cell, name, table or sheet called that.";
const NOT_CELLS: &str = "This name does not stand for cells.";
const HIDDEN_SHEET: &str = "This is on a hidden sheet. Show the sheet first.";
const HIDDEN_CELLS: &str = "This is in hidden rows or columns.";
const APART: &str = "All areas have to be on the same sheet.";
const NO_SPECIAL: &str = "There are no such cells here.";
const TOO_MANY: &str = "These cells are in too many places. Select a smaller range first.";

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        UNKNOWN => "لا توجد خلية ولا اسم ولا جدول ولا ورقة بهذا الاسم.",
        NOT_CELLS => "هذا الاسم لا يدل على خلايا.",
        HIDDEN_SHEET => "المكان في ورقة مخفية. أظهر الورقة أولًا.",
        HIDDEN_CELLS => "المكان في صفوف أو أعمدة مخفية.",
        APART => "يجب أن تكون كل النطاقات في الورقة نفسها.",
        NO_SPECIAL => "لا توجد هنا خلايا من هذا النوع.",
        TOO_MANY => "هذه الخلايا في مواضع كثيرة جدًا. حدد نطاقًا أصغر أولًا.",
        _ => return None,
    })
}

/// A name, how it is searched for, and where it leads if that is one place.
struct Named {
    name: SharedString,
    key: String,
    place: Option<jadawel_core::Place>,
}

/// The names of the workbook as it was then, seen from this sheet.
pub(super) struct Names {
    revision: u64,
    sheet: usize,
    active: (u32, u32),
    all: Vec<Named>,
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let places = win.global::<Places>();
    let weak = win.as_weak();
    let model = editor.clone();
    places.on_refresh(move |typed| {
        let Some(w) = weak.upgrade() else { return };
        let mut e = model.borrow_mut();
        w.global::<Places>()
            .set_recent(ModelRc::from(Rc::new(VecModel::from(
                e.recent_places.clone(),
            ))));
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
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|()| e.go_to(&typed));
        tracing::debug!(
            success = result.is_ok(),
            sheet = e.sheet,
            "Go To destination"
        );
        e.finish(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    places.on_special(move |kind| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.commit_here(&w).and_then(|()| match kind.as_str() {
            "picture" => e.next_picture(w.get_ui_rtl()),
            kind => e.go_to_special(kind),
        });
        tracing::debug!(success = result.is_ok(), "Go To special");
        e.finish(&w, result)
    });
}

impl Editor {
    pub(super) fn go_to(&mut self, typed: &str) -> Result<()> {
        let places = find_places_at(self.session.workbook(), self.sheet, self.active(), typed);
        let places = places.map_err(|why| {
            invalid(match why {
                NoPlace::Unknown => UNKNOWN,
                NoPlace::NotCells => NOT_CELLS,
                NoPlace::Hidden => HIDDEN_SHEET,
                NoPlace::Apart => APART,
            })
        })?;
        let on = places.first().map_or(self.sheet, |place| place.sheet);
        let sheet = &self.session.workbook().sheets[on];
        let mut areas = Vec::new();
        for cells in places.iter().filter_map(|place| place.cells) {
            // Hidden cells at the edges are left out. Otherwise the ones next to them would
            // be selected, which are not part of it.
            let first = (cells.start_row, cells.start_col);
            let is_one = first == (cells.end_row, cells.end_col);
            let merged = sheet.merged_range_at(first.0, first.1);
            let area = merged.filter(|_| is_one).unwrap_or(cells);
            let Some(shown) = shown_part(sheet, area) else {
                continue;
            };
            let shown = if is_one { cells } else { shown };
            if !areas.contains(&shown) {
                areas.push(shown);
            }
        }
        if areas.is_empty() && places.iter().any(|place| place.cells.is_some()) {
            return Err(invalid(HIDDEN_CELLS));
        }
        // Store resolved addresses so unqualified references still work from other sheets.
        let mut recent = format!("'{}'!", sheet.name.replace('\'', "''"));
        for (i, area) in areas.iter().enumerate() {
            if i > 0 {
                recent.push(',');
            }
            recent.push_str(&format_cell_ref(area.start_row, area.start_col));
            if (area.start_row, area.start_col) != (area.end_row, area.end_col) {
                recent.push(':');
                recent.push_str(&format_cell_ref(area.end_row, area.end_col));
            }
        }
        self.recent_places.retain(|place| place.as_str() != recent);
        self.recent_places.insert(0, recent.into());
        self.recent_places.truncate(10);
        self.sheet = on;
        self.select_all_of(&areas);
        Ok(())
    }

    /// Select the cells of this kind: among the selected ones, or in the whole sheet when only
    /// one cell is selected.
    fn go_to_special(&mut self, kind: &str) -> Result<()> {
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        let mut within = self.selected_areas();
        let sheet = self.current();
        if let [area] = within[..] {
            let first = (area.start_row, area.start_col);
            let is_one = first == (area.end_row, area.end_col)
                || sheet.merged_range_at(first.0, first.1) == Some(area);
            if is_one {
                let (rows, cols) = (MAX_EXCEL_ROWS - 1, MAX_EXCEL_COLS - 1);
                within = std::iter::once(MergedRange::clamped(0, 0, rows, cols)).collect();
            }
        }
        let regular = |kind| special_cells(sheet, &within, kind);
        let cells = match kind {
            "blanks" => regular(Special::Blanks),
            "constants" => regular(Special::Constants),
            "formulas" => regular(Special::Formulas),
            "errors" => regular(Special::Errors),
            "visible" => regular(Special::Visible),
            "region" => {
                let (row, col) = self.active();
                special_cells(sheet, &[table::block(sheet, row, col)], Special::Visible)
            }
            "comments" => {
                self.session
                    .metadata_cells(self.sheet, &within, SpecialMetadata::Comments)
            }
            "formats" => self.session.metadata_cells(
                self.sheet,
                &within,
                SpecialMetadata::ConditionalFormats,
            ),
            "validation" => {
                self.session
                    .metadata_cells(self.sheet, &within, SpecialMetadata::DataValidation)
            }
            "last" => {
                self.stop_adding();
                self.choose(false, Go::Move, |e| e.jump("last", false));
                return Ok(());
            }
            _ => Err(NoSpecial::Missing),
        }
        .map_err(|why| {
            invalid(match why {
                NoSpecial::Missing => NO_SPECIAL,
                NoSpecial::TooMany => TOO_MANY,
            })
        })?;
        self.select_all_of(&cells);
        self.keep_exact();
        Ok(())
    }

    /// Select these areas of the sheet, each from its first cell on, as when somebody drags
    /// to it.
    pub(super) fn select_all_of(&mut self, areas: &[MergedRange]) {
        self.stop_adding();
        let mut areas = areas.iter().map(|area| SelectionRange {
            anchor_row: area.end_row,
            anchor_col: area.end_col,
            focus_row: area.start_row,
            focus_col: area.start_col,
        });
        if let Some(first) = areas.next() {
            self.viewport.selection = Some(first);
        }
        self.lay_out();
        self.viewport.exact.clear();
        self.select_others(areas.collect());
        self.reveal();
    }

    /// Relative destinations change even when only the selection moves.
    fn names(&mut self) -> &[Named] {
        let (revision, sheet) = (self.session.revision(), self.sheet);
        let active = self.active();
        let known = self.names.take();
        let known = known.filter(|names| {
            (names.revision, names.sheet, names.active) == (revision, sheet, active)
        });
        let names = known.unwrap_or_else(|| {
            let all = named_places_at(self.session.workbook(), sheet, active);
            let all = all.into_iter().map(|(name, places)| Named {
                key: search_key(&name),
                name: name.into(),
                place: match places[..] {
                    [place] => Some(place),
                    _ => None,
                },
            });
            Names {
                revision,
                sheet,
                active,
                all: all.collect(),
            }
        });
        &self.names.insert(names).all
    }

    /// The name box shows the name of the selected cells, if they have one.
    pub(super) fn sync_name(&mut self, w: &Window) {
        let is_one = self.other_areas().is_empty();
        let name = self.viewport.selection.filter(|_| is_one).and_then(|_| {
            let (r1, c1, r2, c2) = self.selected_cells();
            let merged = self.layout.merged_range_at(r1, c1);
            let merged = merged.filter(|_| (r1, c1) == (r2, c2));
            let area = merged.unwrap_or(MergedRange::clamped(r1, c1, r2, c2));
            let sheet = self.sheet;
            let mut names = self.names().iter();
            // A name can also be that of only the first cell of a merged one.
            let first = MergedRange::clamped(r1, c1, r1, c1);
            let found = names.find(|name| {
                let Some(place) = name.place else {
                    return false;
                };
                let cells = place.cells;
                let is_it = cells == Some(area) || merged.is_some() && cells == Some(first);
                place.sheet == sheet && is_it
            });
            found.map(|name| name.name.clone())
        });
        w.set_place_name(name.unwrap_or_default());
    }
}
