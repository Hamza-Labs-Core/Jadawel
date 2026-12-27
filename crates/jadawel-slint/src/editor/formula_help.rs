// SPDX-License-Identifier: MPL-2.0
//! Help with the formula that is being typed: what a word could become, the arguments of the
//! function at the caret, the cells that it names, and the window with all functions.
use super::*;
use crate::{FormulaHelp, HelpCells, HelpLine, HelpPart};
use jadawel_core::formula::functions::{function, functions, Function, Kind, EXAMPLE_SHEET};
use jadawel_core::formula::{help, insert_function, references, Help, Offer};
use jadawel_core::model::MergedRange;
use jadawel_core::typing::Region;
use jadawel_core::{names_for_formulas, search_key};

/// The frames of the cells that a formula names. They can be told apart on both pages.
const FRAMES: [Color; 6] = [
    Color::rgb(59, 130, 246),
    Color::rgb(220, 76, 62),
    Color::rgb(147, 97, 235),
    Color::rgb(217, 119, 6),
    Color::rgb(14, 148, 160),
    Color::rgb(214, 72, 150),
];
/// Most frames that are drawn, and most cells that the card lists.
const MAX_FRAMES: usize = 32;
const MAX_LISTED: usize = 5;
/// The letters of the arguments that have room in the card and in the window.
const CARD_LETTERS: usize = 50;
const WINDOW_LETTERS: usize = 34;

#[derive(Default)]
pub(super) struct State {
    /// The text and the caret that the card is about.
    seen: Option<(SharedString, i32)>,
    /// The workbook that the examples are worked out in.
    sample: Option<EditSession>,
    listed: Vec<&'static Function>,
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let global = win.global::<FormulaHelp>();
    let weak = win.as_weak();
    let state = editor.clone();
    global.on_refresh(move |caret| {
        let Some(w) = weak.upgrade() else { return };
        state.borrow_mut().refresh_help(&w, caret);
    });
    let weak = win.as_weak();
    let state = editor.clone();
    global.on_accept(move |index, caret| {
        let Some(w) = weak.upgrade() else { return -1 };
        let draft = w.get_draft();
        let help = usize::try_from(caret).map(|at| state.borrow().help_at(&draft, at));
        let accepted = help.ok().zip(usize::try_from(index).ok());
        let accepted = accepted.and_then(|(help, index)| help.accept(&draft, index));
        write(&w, accepted)
    });
    let weak = win.as_weak();
    global.on_insert(move |name, caret| {
        let Some(w) = weak.upgrade() else { return -1 };
        let caret = usize::try_from(caret).unwrap_or_default();
        let found = function(&name);
        write(
            &w,
            found.and_then(|one| insert_function(&w.get_draft(), caret, one)),
        )
    });
    global.on_takes_function(|text| text.trim().is_empty() || text.starts_with('='));
    let weak = win.as_weak();
    let state = editor.clone();
    global.on_search(move |typed, kind| {
        let Some(w) = weak.upgrade() else { return };
        state.borrow_mut().list_functions(&w, &typed, kind);
    });
    let weak = win.as_weak();
    let state = editor.clone();
    global.on_show(move |index| {
        let Some(w) = weak.upgrade() else { return };
        state.borrow_mut().show_function(&w, index);
    });
}

/// Change the text that is typed. Returns where the caret goes.
fn write(w: &Window, text: Option<(String, usize)>) -> i32 {
    let can_write = !w.get_read_only() && !w.get_update_installing();
    text.filter(|_| can_write).map_or(-1, |(text, caret)| {
        w.set_draft(text.into());
        caret as i32
    })
}

fn has_decimal_comma() -> bool {
    crate::region::region().has_decimal_comma == Some(true)
}

/// `SUM(number1, [number2], …)` in pieces. When it is long, only what is around the current
/// argument.
fn parts(function: &Function, current: Option<usize>, arabic: bool, room: usize) -> Vec<HelpPart> {
    let part = |text: &str, current| HelpPart {
        text: text.into(),
        current,
    };
    let separator = if has_decimal_comma() { "; " } else { ", " };
    let arguments = function.arguments(current.unwrap_or(0), arabic);
    let names: Vec<String> = arguments
        .iter()
        .map(|one| match one.is_optional {
            true => format!("[{}]", one.name),
            false => one.name.clone(),
        })
        .collect();
    let at = current.unwrap_or(0).min(names.len().saturating_sub(1));
    let (mut first, mut end) = (at, (at + 1).min(names.len()));
    let mut left = room.saturating_sub(names.get(at).map_or(0, |name| name.chars().count()));
    // To both sides in turn.
    loop {
        let mut take = |index: usize| {
            let length = names[index].chars().count() + 2;
            let fits = length <= left;
            left = if fits { left - length } else { 0 };
            fits
        };
        let after = end < names.len() && take(end);
        end += usize::from(after);
        let before = first > 0 && take(first - 1);
        first -= usize::from(before);
        if !after && !before {
            break;
        }
    }
    let mut all = vec![part(&format!("{}(", function.name), false)];
    if first > 0 {
        all.push(part(&format!("…{separator}"), false));
    }
    for (index, name) in names.iter().enumerate().take(end).skip(first) {
        if index > first {
            all.push(part(separator, false));
        }
        all.push(part(name, current == Some(index)));
    }
    if end < names.len() || function.goes_on() {
        all.push(part(&format!("{separator}…"), false));
    }
    all.push(part(")", false));
    all
}

fn line_of(offer: &Offer, arabic: bool) -> HelpLine {
    let note = match offer {
        Offer::Function(function) => function.note(arabic),
        Offer::Name(_) if arabic => "اسم",
        Offer::Name(_) => "Name",
        Offer::Table(_) if arabic => "جدول",
        Offer::Table(_) => "Table",
        Offer::Choice(choice) => choice.note(arabic),
    };
    HelpLine {
        name: offer.label().into(),
        note: note.into(),
    }
}

/// The cells of the examples, with room for the results beside them.
fn sample() -> Result<EditSession> {
    let mut session = EditSession::new_blank(false);
    // Some examples give no result while the signs are not known.
    let region = crate::region::region();
    session.set_region(Region {
        has_decimal_comma: Some(region.has_decimal_comma == Some(true)),
        thousands: Some(region.signs().thousands),
        ..region
    });
    for (row, texts) in (0..).zip(EXAMPLE_SHEET) {
        for (col, text) in (0..).zip(texts) {
            session.set_cell_input(0, row, col, text)?;
        }
    }
    // For the examples about formulas.
    session.set_cell_input(0, 0, 5, "=1+1")?;
    Ok(session)
}

/// Where an example stands, away from its cells.
const RESULT: (u32, u32) = (0, 7);

/// What an example gives. Several values are listed one after the other.
fn result_of(session: &mut EditSession, example: &str) -> Result<String> {
    let (row, col) = RESULT;
    let typed = format!("={}", session.workbook().typed_formula(example));
    session.set_cell_input(0, row, col, &typed)?;
    let book = session.workbook();
    let one = MergedRange::clamped(row, col, row, col);
    let filled = book.sheets[0].filled_by(row, col).unwrap_or(one);
    let rows = filled.start_row..=filled.end_row;
    let cells = rows.flat_map(|row| (filled.start_col..=filled.end_col).map(move |col| (row, col)));
    let mut texts: Vec<String> = cells
        .take(7)
        .map(|(row, col)| shown_text(book, 0, row, col))
        .collect();
    if texts.len() > 6 {
        texts[6] = "…".into();
    }
    session.undo();
    Ok(texts.join(" · "))
}

impl Editor {
    fn help_at(&self, draft: &str, caret: usize) -> Help {
        let names = names_for_formulas(self.session.workbook(), self.formula_sheet());
        help(draft, caret, has_decimal_comma(), &names)
    }

    /// The cells that the formula names: their text, their sheet, the area and the color.
    fn named_cells(&self, draft: &str) -> Vec<(String, usize, MergedRange, Color)> {
        let sheets = &self.session.workbook().sheets;
        let mut found: Vec<(String, usize, MergedRange, Color)> = Vec::new();
        for one in references(draft) {
            let sheet = match &one.sheet {
                Some(name) => {
                    let key = name.to_lowercase();
                    sheets.iter().position(|s| s.name.to_lowercase() == key)
                }
                None => Some(self.formula_sheet()),
            };
            let Some(sheet) = sheet else { continue };
            if found.len() == MAX_FRAMES {
                break;
            }
            if !found
                .iter()
                .any(|(_, s, area, _)| (*s, *area) == (sheet, one.area))
            {
                let color = FRAMES[found.len() % FRAMES.len()];
                found.push((draft[one.range].to_owned(), sheet, one.area, color));
            }
        }
        found
    }

    /// Frames around the cells of the formula that are on the sheet that is shown. `true` if
    /// they are others than before.
    fn mark_named(&mut self, draft: &str) -> bool {
        let named = self.named_cells(draft).into_iter();
        let named = named.filter(|(_, sheet, ..)| *sheet == self.sheet);
        let named = named.map(|(_, _, area, color)| {
            let is_one = (area.start_row, area.start_col) == (area.end_row, area.end_col);
            // One cell stands for all of a merged one.
            let merged = self.layout.merged_range_at(area.start_row, area.start_col);
            (merged.filter(|_| is_one).unwrap_or(area), color)
        });
        let named: Vec<_> = named.collect();
        let is_new = named != self.viewport.named;
        self.viewport.named = named;
        is_new
    }

    /// The caret that the card is about.
    pub(super) fn help_caret(&self) -> Option<i32> {
        self.help.seen.as_ref().map(|(_, caret)| *caret)
    }

    /// Nothing is typed any more.
    pub(super) fn clear_help(&mut self, w: &Window) {
        self.viewport.named.clear();
        self.help.seen = None;
        show(w, &Help::default(), Vec::new());
    }

    pub(super) fn refresh_help(&mut self, w: &Window, caret: i32) {
        let now = (w.get_draft(), caret);
        if self.help.seen.as_ref() == Some(&now) {
            return;
        }
        let draft = now.0.clone();
        self.help.seen = Some(now);
        let is_typed = caret != -1 && draft.starts_with('=');
        if caret == -1 {
            w.global::<FormulaHelp>().set_closed(false);
        }
        let help = usize::try_from(caret).ok().filter(|_| is_typed);
        let help = help.map(|at| self.help_at(&draft, at)).unwrap_or_default();
        let named = if is_typed && help.call.is_some() {
            self.named_cells(&draft)
        } else {
            Vec::new()
        };
        show(w, &help, named);
        if self.mark_named(if is_typed { &draft } else { "" }) {
            self.paint(w);
        }
    }

    fn list_functions(&mut self, w: &Window, typed: &str, kind: i32) {
        let arabic = w.get_ui_rtl();
        let global = w.global::<FormulaHelp>();
        let all = if arabic {
            "كل الدوال"
        } else {
            "All functions"
        };
        let kinds = std::iter::once(all).chain(Kind::ALL.iter().map(|kind| kind.label(arabic)));
        let kinds: Vec<SharedString> = kinds.map(Into::into).collect();
        // Setting them again would take the keyboard from the list of the kinds.
        if !global.get_kinds().iter().eq(kinds.iter().cloned()) {
            global.set_kinds(model(kinds));
        }
        let kind = usize::try_from(kind - 1).ok();
        let kind = kind.and_then(|index| Kind::ALL.get(index));
        let typed = search_key(typed);
        let typed = typed.trim().trim_start_matches('=');
        let rank = |one: &&'static Function| -> Option<u8> {
            let name = search_key(one.name);
            if name.starts_with(typed) {
                return Some(0);
            }
            if name.contains(typed) {
                return Some(1);
            }
            let notes = [one.note(arabic), one.note(!arabic)];
            let mut notes = (2..).zip(notes);
            notes.find_map(|(rank, note)| search_key(note).contains(typed).then_some(rank))
        };
        let of_kind = functions().iter();
        let of_kind = of_kind.filter(|one| kind.is_none_or(|kind| one.kind == *kind));
        let mut found: Vec<_> = of_kind.filter_map(|one| Some((rank(&one)?, one))).collect();
        found.sort_by_key(|(rank, _)| *rank);
        self.help.listed = found.into_iter().map(|(_, one)| one).collect();
        let lines = self.help.listed.iter().map(|one| HelpLine {
            name: one.name.into(),
            note: one.note(arabic).into(),
        });
        global.set_functions(model(lines.collect()));
    }

    fn show_function(&mut self, w: &Window, index: i32) {
        let arabic = w.get_ui_rtl();
        let global = w.global::<FormulaHelp>();
        let at = usize::try_from(index).ok();
        let Some(one) = at.and_then(|at| self.help.listed.get(at)).copied() else {
            return;
        };
        if self.help.sample.is_none() {
            self.help.sample = sample().ok();
            let cells = self.help.sample.as_ref().map(|session| {
                let cells = (0..6).flat_map(|row| (0..4).map(move |col| (row, col)));
                let book = session.workbook();
                cells
                    .map(|(row, col)| shown_text(book, 0, row, col).into())
                    .collect()
            });
            global.set_sample(model(cells.unwrap_or_default()));
        }
        global.set_about_parts(model(parts(one, None, arabic, WINDOW_LETTERS)));
        global.set_about_note(one.note(arabic).into());
        let example = self.session.workbook().typed_formula(one.example);
        global.set_about_example(format!("={example}").into());
        if one.requires_external_source() {
            global.set_about_result(Default::default());
            return;
        }
        let result = self.help.sample.as_mut();
        let result = result.and_then(|session| result_of(session, one.example).ok());
        global.set_about_result(result.unwrap_or_default().into());
    }
}

/// Fill the card.
fn show(w: &Window, help: &Help, named: Vec<(String, usize, MergedRange, Color)>) {
    let arabic = w.get_ui_rtl();
    let global = w.global::<FormulaHelp>();
    global.set_chosen(-1);
    let offers = help.offers.iter().map(|offer| line_of(offer, arabic));
    global.set_offers(model(offers.collect()));
    let Some((function, at)) = help.call else {
        global.set_called("".into());
        global.set_argument("".into());
        return;
    };
    let pieces = parts(function, Some(at), arabic, CARD_LETTERS);
    let current = pieces.iter().find(|part| part.current);
    global.set_argument(current.map(|part| part.text.clone()).unwrap_or_default());
    global.set_called(function.name.into());
    global.set_note(function.note(arabic).into());
    global.set_parts(model(pieces));
    let cells = named
        .into_iter()
        .take(MAX_LISTED)
        .map(|(text, _, _, color)| HelpCells {
            text: old_results::whole(&shorter(text)).into(),
            shade: slint::Color::from_rgb_u8(color.r, color.g, color.b),
        });
    global.set_cells(model(cells.collect()));
}

/// The name of a sheet can be long, and the cells are at the end.
fn shorter(text: String) -> String {
    let count = text.chars().count();
    if count <= 18 {
        return text;
    }
    let end: String = text.chars().skip(count - 17).collect();
    format!("…{end}")
}
