// SPDX-License-Identifier: MPL-2.0
//! Results that may be out of date: what a cell says about it, and the pane that lists them.
use super::*;
use crate::{OldResults, OldRow};
use jadawel_core::formula::{functions::function, parse_formula, Expr, OldResult};

/// The list shows this many cells at a time.
const PAGE: usize = 200;

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let pane = win.global::<OldResults>();
    let weak = win.as_weak();
    let model = editor.clone();
    pane.on_show(move || {
        if let Some(w) = weak.upgrade() {
            model.borrow_mut().sync_old_results(&w);
        }
    });
    let weak = win.as_weak();
    let model = editor.clone();
    pane.on_turn(move |by| {
        let Some(w) = weak.upgrade() else {
            return;
        };
        let mut editor = model.borrow_mut();
        let by = by as isize;
        editor.old_page = editor.old_page.saturating_add_signed(by);
        editor.sync_old_results(&w);
    });
    let weak = win.as_weak();
    let model = editor.clone();
    pane.on_go(move |row| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        model.borrow_mut().go_to_old(&w, row as usize)
    });
}

/// The name of a function as people know it.
fn plain_name(name: &str) -> &str {
    let name = name.strip_prefix("_xlfn.").unwrap_or(name);
    name.strip_prefix("_xlws.").unwrap_or(name)
}

/// Keeps a name or an address whole in a sentence of the other direction.
pub(super) fn whole(text: &str) -> String {
    format!("\u{2068}{text}\u{2069}")
}

impl Editor {
    /// A cell with its sheet, unless that is the one on the screen.
    fn cell_name(&self, (sheet, row, col): (usize, u32, u32)) -> String {
        let cell = format_cell_ref(row, col);
        match self.session.workbook().sheets.get(sheet) {
            Some(other) if sheet != self.sheet => whole(&format!("{}!{cell}", other.name)),
            _ => whole(&cell),
        }
    }

    fn reason(&self, why: &OldResult, ar: bool) -> String {
        if let OldResult::Function(name) = why {
            if let Some(call) = function(plain_name(name)).filter(|f| f.requires_external_source())
            {
                return format!("{} — {}", whole(call.name), call.note(ar));
            }
        }
        match (why, ar) {
            (OldResult::Function(name), false) => {
                format!(
                    "Jadawel does not know the function {}.",
                    whole(plain_name(name))
                )
            }
            (OldResult::Function(name), true) => {
                format!("لا يعرف جداول الدالة {}.", whole(plain_name(name)))
            }
            (OldResult::Name(name), false) => {
                format!("Jadawel does not know the name {}.", whole(name))
            }
            (OldResult::Name(name), true) => format!("لا يعرف جداول الاسم {}.", whole(name)),
            (OldResult::TooLarge, false) => "The formula takes too long to work out.".into(),
            (OldResult::TooLarge, true) => "حساب هذه الصيغة يستغرق وقتًا أطول من اللازم.".into(),
            (OldResult::Reads(at), false) => {
                let cell = self.cell_name(*at);
                format!("It depends on {cell}, which has no new result.")
            }
            (OldResult::Reads(at), true) => {
                format!(
                    "تعتمد على الخلية {}، وليس لها نتيجة جديدة.",
                    self.cell_name(*at)
                )
            }
            (OldResult::OtherFile, false) => {
                "It reads another workbook, and Jadawel does not open that.".into()
            }
            (OldResult::OtherFile, true) => "تقرأ الصيغة من ملف آخر، ولا يفتحه جداول.".into(),
            (_, false) => "Jadawel cannot work out part of the formula.".into(),
            (_, true) => "لا يستطيع جداول حساب جزء من الصيغة.".into(),
        }
    }

    /// What a cell with such a result says about it.
    pub(super) fn old_note(&self, row: u32, col: u32, ar: bool) -> Option<String> {
        let (_, why) = self.session.old_result(self.sheet, row, col)?;
        let start = match ar {
            true => "قد تكون هذه النتيجة قديمة.",
            false => "This result may be out of date.",
        };
        Some(format!("{start} {}", self.reason(why, ar)))
    }

    // On first open there may be no recalculation report yet. Inspect the
    // stored call without evaluating any argument or exposing hidden formulas.
    pub(super) fn external_call(
        &self,
        row: u32,
        col: u32,
        ar: bool,
    ) -> Option<(String, Option<String>)> {
        let book = self.session.workbook();
        let sheet = book.sheets.get(self.sheet)?;
        let cell = sheet.get_cell(row, col)?;
        let formula = cell.formula.as_deref()?;
        if sheet.hides_formula(book, cell) {
            return None;
        }
        let (name, _) = formula.split_once('(')?;
        let call = function(plain_name(name.trim())).filter(|f| f.requires_external_source())?;
        let note = format!("{} — {}", whole(call.name), call.note(ar));
        if call.name != "IMAGE" {
            return Some((note, None));
        }
        let address = (|| {
            let Expr::Call { name, args } = parse_formula(formula, 64).ok()? else {
                return None;
            };
            if name != "IMAGE" || args.len() > 5 {
                return None;
            }
            let url = match args.first()? {
                Expr::Text(text) => text.to_string(),
                Expr::CellRef {
                    sheet: None,
                    row,
                    col,
                } => {
                    let source = sheet.get_cell(*row, *col)?;
                    if sheet.hides_formula(book, source) {
                        return None;
                    }
                    source.value.to_plain_string()
                }
                _ => return None,
            };
            crate::shared::picture_address(&url).then_some(url)
        })();
        if address.is_none() {
            return Some((
                if ar {
                    "تحتاج الصورة إلى رابط آمن في الصيغة أو في خلية من هذه الورقة."
                } else {
                    "IMAGE needs an HTTPS address in quotes or in a cell on this sheet."
                }
                .into(),
                None,
            ));
        }
        Some((note, address))
    }

    /// The cells of the list: first those with a reason of their own.
    fn listed_old(&self) -> impl Iterator<Item = (&(usize, u32, u32), &OldResult)> {
        let old = &self.session.recalc_report().old_results;
        let reads = |why: &OldResult| matches!(why, OldResult::Reads(_));
        let own = old.iter().filter(move |(_, why)| !reads(why));
        own.chain(old.iter().filter(move |(_, why)| reads(why)))
    }

    pub(super) fn sync_old_results(&mut self, w: &Window) {
        let pane = w.global::<OldResults>();
        let ar = w.get_ui_rtl();
        let report = self.session.recalc_report();
        let count = report.old_results.len();
        let is_complete = report.evaluated_cells > 0 && !report.incomplete();
        pane.set_count(count as i32);
        pane.set_complete(is_complete);
        self.old_page = self.old_page.min(count.saturating_sub(1) / PAGE);
        if !pane.get_open() {
            return;
        }
        let start = self.old_page * PAGE;
        let end = count.min(start + PAGE);
        pane.set_start(start as i32);
        pane.set_place(match (count > PAGE, ar) {
            (false, _) => "".into(),
            (true, false) => format!("{}–{end} of {count}", start + 1).into(),
            (true, true) => format!("{}–{end} من {count}", start + 1).into(),
        });
        let book = self.session.workbook();
        let rows: Vec<OldRow> = self
            .listed_old()
            .skip(start)
            .take(PAGE)
            .map(|(&at, why)| OldRow {
                cell: self.cell_name(at).into(),
                reason: self.reason(why, ar).into(),
                value: shown_text(book, at.0, at.1, at.2).into(),
            })
            .collect();
        // The rows stay the same ones for the keyboard and a screen reader.
        let old = pane.get_rows();
        if !old.iter().eq(rows.iter().cloned()) {
            pane.set_rows(ModelRc::new(VecModel::from(rows)));
        }
    }

    fn go_to_old(&mut self, w: &Window, row: usize) -> bool {
        let row = self.old_page * PAGE + row;
        let Some((sheet, r, c)) = self.listed_old().nth(row).map(|(at, _)| *at) else {
            return false;
        };
        let result = self.commit(w).and_then(|()| {
            let is_there = |s: &Sheet| s.is_visible();
            if !self
                .session
                .workbook()
                .sheets
                .get(sheet)
                .is_some_and(is_there)
            {
                return Err(invalid("This cell is on a hidden sheet."));
            }
            if sheet != self.sheet {
                self.sheet = sheet;
                self.lay_out();
            }
            self.select(r, c, false);
            Ok(())
        });
        self.finish(w, result)
    }
}
