// SPDX-License-Identifier: MPL-2.0
//! Replace in the find card, and a search that goes on in the other sheets.
use super::*;
use crate::FindBar;
use jadawel_core::edit::{ReplaceIn, ReplaceReport};
use jadawel_core::model::FindOptions;

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let weak = win.as_weak();
    let model = editor.clone();
    win.global::<FindBar>().on_replace(move |all| {
        if let Some(w) = weak.upgrade().filter(|w| !w.get_update_installing()) {
            model.borrow_mut().replace(&w, all);
        }
    });
}

pub(super) fn options(w: &Window) -> FindOptions {
    let bar = w.global::<FindBar>();
    FindOptions {
        match_case: bar.get_match_case(),
        whole_cell: bar.get_whole_cell(),
        formulas: bar.get_formulas(),
        exact: bar.get_exact(),
    }
}

/// What a replacement did, for the find card.
fn summary(report: ReplaceReport, formulas: bool, arabic: bool) -> String {
    let mut text = match (report.cells, arabic) {
        (0, false) if report.left == 0 => return "Nothing to replace.".into(),
        (0, true) if report.left == 0 => return "لا شيء لاستبداله.".into(),
        (0, _) => String::new(),
        (1, false) => "Replaced in 1 cell. ".into(),
        (n, false) => format!("Replaced in {n} cells. "),
        (1, true) => "تم الاستبدال في خلية واحدة. ".into(),
        (2, true) => "تم الاستبدال في خليتين. ".into(),
        (n, true) if (3..=10).contains(&(n % 100)) => format!("تم الاستبدال في {n} خلايا. "),
        (n, true) => format!("تم الاستبدال في {n} خلية. "),
    };
    if report.left > 0 {
        let left = match (report.left, arabic) {
            (1, false) => "1 cell is as it was: ".into(),
            (n, false) => format!("{n} cells are as they were: "),
            (1, true) => "بقيت خلية واحدة كما هي: ".into(),
            (2, true) => "بقيت خليتان كما هما: ".into(),
            (n, true) if (3..=10).contains(&(n % 100)) => format!("بقيت {n} خلايا كما هي: "),
            (n, true) => format!("بقيت {n} خلية كما هي: "),
        };
        let why = match (formulas, arabic) {
            (false, false) => "the text is in the result of a formula or in a number format.",
            (false, true) => "النص في ناتج صيغة أو في تنسيق رقم.",
            (true, false) => "the formula would no longer be valid.",
            (true, true) => "لن تكون الصيغة صالحة بعد الاستبدال.",
        };
        text.push_str(&left);
        text.push_str(why);
    }
    text.trim_end().to_owned()
}

impl Editor {
    fn replace(&mut self, w: &Window, all: bool) {
        let query = w.get_find_query();
        let bar = w.global::<FindBar>();
        if query.is_empty() {
            return;
        }
        if let Err(error) = self.commit_here(w) {
            self.finish(w, Err(error));
            return;
        }
        let options = options(w);
        let place = if !all {
            self.refresh_find(w);
            let s = self.selection();
            let cell = self.viewport.current_find_match.filter(|&(row, col)| {
                let (r1, c1, r2, c2) = s.normalized();
                (r1..=r2).contains(&row) && (c1..=c2).contains(&col)
            });
            let Some((row, col)) = cell else {
                // Show the match first. The next press replaces it.
                self.find_step(w, true);
                return;
            };
            ReplaceIn::Cell(self.sheet, row, col)
        } else if bar.get_workbook() {
            ReplaceIn::Workbook
        } else {
            ReplaceIn::Sheet(self.sheet)
        };
        match self
            .session
            .replace(&query, &bar.get_with(), options, place)
        {
            Ok(report) => {
                if report.cells > 0 {
                    self.lay_out();
                }
                self.finish(w, Ok(()));
                if !all {
                    self.find_step(w, true);
                }
                let text = if all || report.cells == 0 {
                    summary(report, options.formulas, w.get_ui_rtl())
                } else {
                    String::new()
                };
                bar.set_result(text.into());
            }
            Err(error) => {
                self.finish(w, Err(error));
            }
        }
    }

    /// Search on in the next sheet that has the text, or in the one before. `false` when
    /// there is none, or the search is for one sheet.
    pub(super) fn find_in_other_sheets(&mut self, w: &Window, forward: bool) -> bool {
        let Some(search) = self.search.as_ref() else {
            return false;
        };
        if !w.global::<FindBar>().get_workbook() {
            return false;
        }
        let mut matcher = search.matcher.clone();
        let book = self.session.workbook();
        let count = book.sheets.len();
        for step in 1..count {
            let index = (self.sheet + if forward { step } else { count - step }) % count;
            let sheet = &book.sheets[index];
            if !sheet.is_visible() {
                continue;
            }
            let (mut cursor, mut found) = (None, None);
            loop {
                let (hits, next) =
                    sheet.find_cells_batch_with(&mut matcher, book, cursor, FIND_BATCH_CELLS);
                let hit = if forward { hits.first() } else { hits.last() };
                found = hit.copied().or(found);
                cursor = next;
                if next.is_none() || (forward && found.is_some()) {
                    break;
                }
            }
            if let Some((row, col)) = found {
                self.sheet = index;
                self.lay_out();
                self.select(row, col, false);
                self.refresh_find(w);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_counts_in_both_languages() {
        let text = |cells, left, arabic| summary(ReplaceReport { cells, left }, false, arabic);
        assert_eq!(text(0, 0, false), "Nothing to replace.");
        assert_eq!(text(1, 0, false), "Replaced in 1 cell.");
        assert!(text(12, 2, false).starts_with("Replaced in 12 cells. 2 cells are as they were"));
        assert_eq!(text(2, 0, true), "تم الاستبدال في خليتين.");
        assert_eq!(text(5, 0, true), "تم الاستبدال في 5 خلايا.");
        assert_eq!(text(11, 0, true), "تم الاستبدال في 11 خلية.");
        assert_eq!(text(105, 0, true), "تم الاستبدال في 105 خلايا.");
    }
}
