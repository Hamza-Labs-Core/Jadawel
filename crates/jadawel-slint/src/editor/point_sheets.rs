// SPDX-License-Identifier: MPL-2.0
//! Other sheets while a formula is typed. The formula belongs to the cell where it began, so
//! whatever stores it or drops it goes back there first.
use super::old_results::whole;
use super::point::{can_stand, NOT_HERE};
use super::*;

/// What the grid shows of the workbook.
struct Shown {
    sheet: usize,
    selection: Option<SelectionRange>,
    scroll: (f64, f64),
}

/// The cell that the formula is for, while another sheet is shown.
pub(super) struct Home {
    shown: Shown,
    address: SharedString,
}

impl Home {
    /// The sheet of the formula, and its cell there.
    pub(super) fn cell(&self) -> Option<(usize, (u32, u32))> {
        let selection = self.shown.selection?;
        Some((self.shown.sheet, (selection.focus_row, selection.focus_col)))
    }
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.on_visit_sheet(move |index, caret, anchor| {
        weak.upgrade().map_or(NOT_HERE, |w| {
            let mut e = model.borrow_mut();
            e.visit_sheet(&w, index, (caret, anchor))
        })
    });
}

impl Editor {
    fn shown(&self) -> Shown {
        Shown {
            sheet: self.sheet,
            selection: self.viewport.selection,
            scroll: (self.viewport.scroll_x, self.viewport.scroll_y),
        }
    }

    /// The sheet of the cell that the formula is for.
    pub(super) fn formula_sheet(&self) -> usize {
        self.home
            .as_ref()
            .map_or(self.sheet, |home| home.shown.sheet)
    }

    fn show(&mut self, shown: Shown) {
        self.sheet = shown.sheet;
        self.layout = GridLayout::for_editor(self.current());
        self.viewport.selection = shown.selection;
        (self.viewport.scroll_x, self.viewport.scroll_y) = shown.scroll;
        self.normalize_selection();
    }

    /// Show another sheet and keep the formula open, if a cell can stand at the caret. The
    /// index is the one of the list. Returns where the caret goes.
    fn visit_sheet(&mut self, w: &Window, index: i32, caret: (i32, i32)) -> i32 {
        if w.get_update_installing() || self.session.ensure_editable().is_err() {
            return NOT_HERE;
        }
        let draft = w.get_draft();
        let target = self.target(w, caret);
        // Both ends of an area are on one sheet.
        let is_end = draft
            .get(..target.start)
            .is_some_and(|text| text.trim_end().ends_with(':'));
        if is_end || !can_stand(&draft, &target) || self.treats_equals_as_text() {
            return NOT_HERE;
        }
        let sheets = self.session.workbook().sheets.iter().enumerate();
        let mut sheets = sheets.filter(|(_, sheet)| sheet.is_visible());
        let Some((sheet, _)) = sheets.nth(usize::try_from(index).unwrap_or(usize::MAX)) else {
            return NOT_HERE;
        };
        let end = target.end as i32;
        if sheet == self.sheet {
            return end;
        }
        tracing::debug!(
            returning = sheet == self.formula_sheet(),
            "visited sheet during formula entry"
        );
        let is_home = |home: &mut Home| home.shown.sheet == sheet;
        if let Some(home) = self.home.take_if(is_home) {
            self.show(home.shown);
        } else {
            if self.home.is_none() {
                self.home = Some(Home {
                    shown: self.shown(),
                    address: w.get_address(),
                });
            }
            self.show(Shown {
                sheet,
                selection: Some(SelectionRange::single(0, 0)),
                scroll: (0., 0.),
            });
        }
        self.sync_around_draft(w);
        end
    }

    /// Back to the cell that the formula is for, which stays open.
    pub(super) fn go_home(&mut self, w: &Window) {
        if let Some(home) = self.home.take() {
            tracing::debug!("returned to formula cell");
            self.show(home.shown);
            self.sync_around_draft(w);
        }
    }

    /// Store what is typed, for something that is done with the sheet that is shown. The cells
    /// that have the frame are selected then.
    pub(super) fn commit_here(&mut self, w: &Window) -> Result<()> {
        let here = self.home.is_some().then(|| {
            let mut here = self.shown();
            if let Some(pick) = self.pick.as_ref().filter(|pick| pick.sheet == self.sheet) {
                here.selection = Some(pick.cells);
            }
            here
        });
        self.commit(w)?;
        // What is stored is not open any more, also when the command fails.
        w.set_inline_edit(false);
        if let Some(here) = here {
            self.show(here);
            // The window still has the address and the text of the formula's cell.
            self.sync(w);
        }
        Ok(())
    }

    /// Show everything about the sheet, but keep what is typed.
    fn sync_around_draft(&mut self, w: &Window) {
        let (draft, original) = (w.get_draft(), w.get_original());
        let pick = self.pick.take().filter(|pick| pick.draft == draft);
        let home = self.home.take();
        let help = self.help_caret();
        let adds_up = self.adds_up;
        self.sync(w);
        self.adds_up = adds_up;
        w.set_read_only(self.session.ensure_editable().is_err());
        w.set_writes_formula(draft.starts_with('='));
        if let Some(pick) = &pick {
            // A local pick has no qualifier in the draft. Name its sheet while looking away.
            let text = &draft[pick.start..pick.end];
            let local = home.as_ref().is_some_and(|h| h.shown.sheet == pick.sheet);
            w.set_pointed(if local {
                let name = &self.session.workbook().sheets[pick.sheet].name;
                format!("{name}!{text}").into()
            } else {
                text.into()
            });
            self.viewport.pointed = (pick.sheet == self.sheet).then_some(pick.marked);
        }
        w.set_draft(draft);
        w.set_original(original);
        if let Some(home) = &home {
            let name = &self.session.workbook().sheets[home.shown.sheet].name;
            w.set_home_cell(whole(&format!("{name}!{}", home.address)).into());
            w.set_address(home.address.clone());
            // The one of the selected cells is on the other sheet.
            w.set_place_name("".into());
        }
        (self.pick, self.home) = (pick, home);
        // The formula is open, so its help stays too.
        if let Some(caret) = help {
            self.refresh_help(w, caret);
        }
        self.paint(w);
    }
}
