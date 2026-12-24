// SPDX-License-Identifier: MPL-2.0
//! The commands for whole sheets: duplicate, move, hide and color.
use super::format::{parse_colour, shown, COLOUR_MESSAGE};
use super::*;
use crate::SheetTools;
use jadawel_core::edit::HIDE_LAST_SHEET_MESSAGE;

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        HIDE_LAST_SHEET_MESSAGE => {
            "اترك ورقة واحدة ظاهرة على الأقل. أظهر ورقة أخرى قبل إخفاء هذه الورقة."
        }
        "This sheet has a styled chart or diagram that cannot be copied." => {
            "في هذه الورقة مخطط منسّق أو رسم لا يمكن نسخه."
        }
        _ => return None,
    })
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let tools = win.global::<SheetTools>();
    let weak = win.as_weak();
    let model = editor.clone();
    tools.on_run(move |kind, value| {
        let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.run_sheet_tool(&w, &kind, &value);
        e.finish(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    tools.on_move_to(move |from, to| {
        let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.move_shown_sheet(&w, from, to);
        e.finish(&w, result)
    });
}

impl Editor {
    /// The places of the visible sheets in the workbook.
    fn shown_sheets(&self) -> Vec<usize> {
        let sheets = self.session.workbook().sheets.iter().enumerate();
        let shown = sheets.filter(|(_, sheet)| sheet.is_visible());
        shown.map(|(place, _)| place).collect()
    }

    fn run_sheet_tool(&mut self, w: &Window, kind: &str, value: &str) -> Result<()> {
        self.commit_here(w)?;
        self.stop_adding();
        let before = self.place();
        let sheet = self.sheet;
        let shown = self.shown_sheets();
        let at = shown.iter().position(|&place| place == sheet);
        match kind {
            "duplicate" => {
                let copy = self.session.duplicate_sheet(sheet)?;
                self.open_sheet(copy);
            }
            "up" | "down" => {
                let next = at.and_then(|at| match kind {
                    "up" => at.checked_sub(1),
                    _ => Some(at + 1),
                });
                // At the end of the list there is nowhere to go.
                if let Some(&to) = next.and_then(|next| shown.get(next)) {
                    self.session.move_sheet(sheet, to)?;
                    self.sheet = to;
                }
            }
            "hide" => {
                self.session.hide_sheet(sheet)?;
                // The one after it, or else the one before.
                let next = at.and_then(|at| {
                    let before = || at.checked_sub(1).and_then(|before| shown.get(before));
                    shown.get(at + 1).or_else(before)
                });
                if let Some(&next) = next {
                    self.open_sheet(next);
                }
            }
            "color" => {
                let color = match value {
                    "" => None,
                    _ => Some(parse_colour(value).ok_or_else(|| invalid(COLOUR_MESSAGE))?),
                };
                self.session.set_tab_color(sheet, color)?;
            }
            _ => return Err(invalid("Invalid sheet")),
        }
        self.remember_place(before);
        Ok(())
    }

    /// The sheet that is open stays open.
    fn move_shown_sheet(&mut self, w: &Window, from: i32, to: i32) -> Result<()> {
        self.commit_here(w)?;
        self.stop_adding();
        let before = self.place();
        let shown = self.shown_sheets();
        let place = |index: i32| {
            let place = usize::try_from(index).ok().and_then(|i| shown.get(i));
            place.copied().ok_or_else(|| invalid("Invalid sheet"))
        };
        let (from, to) = (place(from)?, place(to)?);
        self.session.move_sheet(from, to)?;
        self.sheet = match self.sheet {
            open if open == from => to,
            open if from < open && open <= to => open - 1,
            open if to <= open && open < from => open + 1,
            open => open,
        };
        self.remember_place(before);
        Ok(())
    }

    /// Go to the first cell of a sheet.
    fn open_sheet(&mut self, sheet: usize) {
        self.sheet = sheet;
        self.viewport.selection = Some(SelectionRange::single(0, 0));
        self.viewport.scroll_x = 0.;
        self.viewport.scroll_y = 0.;
        self.layout = GridLayout::for_editor(self.current());
        self.normalize_selection();
        self.reveal();
    }

    pub(super) fn sync_sheet_tools(&self, w: &Window) {
        let sheets = self.session.workbook().sheets.iter();
        let colors: Vec<slint::Color> = sheets
            .filter(|sheet| sheet.is_visible())
            .map(|sheet| sheet.tab_color.map(shown).unwrap_or_default())
            .collect();
        let tools = w.global::<SheetTools>();
        let own = self.current().tab_color;
        tools.set_has_color(own.is_some());
        tools.set_tab_color(own.map(shown).unwrap_or_default());
        let old = tools.get_colors();
        if !old.iter().eq(colors.iter().copied()) {
            tools.set_colors(ModelRc::from(Rc::new(VecModel::from(colors))));
        }
    }
}
