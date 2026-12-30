// SPDX-License-Identifier: MPL-2.0
//! The commands for whole sheets: duplicate, move, hide and color.
use super::format::{parse_colour, shown, COLOUR_MESSAGE};
use super::*;
use crate::SheetTools;
use base64::{engine::general_purpose::STANDARD, Engine};

const SHEET_PREFIX: &str = "Jadawel-sheet-v1:";
const TRANSFER_ERROR: &str = "This sheet cannot be transferred safely.";
const CLIPBOARD_ERROR: &str = "Copy a sheet in Jadawel first, then try again.";
use jadawel_core::edit::HIDE_LAST_SHEET_MESSAGE;

pub(super) fn in_arabic(message: &str) -> Option<&'static str> {
    Some(match message {
        TRANSFER_ERROR => "لا يمكن نقل هذه الورقة بأمان.",
        CLIPBOARD_ERROR => "انسخ ورقة في جداول أولًا ثم أعد المحاولة.",
        HIDE_LAST_SHEET_MESSAGE => {
            "اترك ورقة واحدة ظاهرة على الأقل. أظهر ورقة أخرى قبل إخفاء هذه الورقة."
        }
        "This sheet has a styled chart or diagram that cannot be copied." => {
            "في هذه الورقة مخطط منسّق أو رسم لا يمكن نسخه."
        }
        _ => return None,
    })
}

/// The words for a color, as the list of sheets counts them: three for each name.
fn words(color: jadawel_core::model::Color) -> i32 {
    let [r, g, b] = [color.r, color.g, color.b].map(i32::from);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let (light, range) = ((most + least) / 2, most - least);
    let tone = match light {
        175.. => 1,
        ..=70 => 2,
        _ => 0,
    };
    if range < 24 {
        return match light {
            ..=30 => 0,
            235.. => 3,
            _ => 6 + tone,
        };
    }
    let hue = if most == r {
        (60 * (g - b) / range + 360) % 360
    } else if most == g {
        120 + 60 * (b - r) / range
    } else {
        240 + 60 * (r - g) / range
    };
    let name = match hue {
        15..=44 if light < 90 => 5,
        15..=44 => 4,
        45..=69 => 6,
        70..=164 => 7,
        165..=194 => 8,
        195..=254 => 9,
        255..=289 => 10,
        290..=344 => 11,
        _ => 3,
    };
    3 * name + tone
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let tools = win.global::<SheetTools>();
    let weak = win.as_weak();
    let model = editor.clone();
    tools.on_run(move |kind, value| {
        let Some(w) = weak.upgrade().filter(can_change) else {
            return false;
        };
        let mut e = model.borrow_mut();
        let result = e.run_sheet_tool(&w, &kind, &value);
        e.finish(&w, result)
    });
    let weak = win.as_weak();
    let model = editor.clone();
    tools.on_move_to(move |from, to| {
        let Some(w) = weak.upgrade().filter(can_change) else {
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
            "copy-sheet" => {
                let bytes = self.session.export_sheet(sheet)?;
                if bytes.len() > COPY_BYTES * 3 / 4 - SHEET_PREFIX.len() {
                    return Err(invalid(TRANSFER_ERROR));
                }
                let payload = format!("{SHEET_PREFIX}{}", STANDARD.encode(bytes));
                self.clipboard.set_text(&payload).map_err(|_| {
                    invalid("Could not copy. The clipboard is not available right now.")
                })?;
                self.notice = Some(
                    if w.get_ui_rtl() {
                        "نُسخت الورقة. اختر لصق ورقة في المصنف الآخر."
                    } else {
                        "Sheet copied. Choose Paste sheet in the other workbook."
                    }
                    .to_owned(),
                );
            }
            "paste-sheet" => {
                let bad = || invalid(CLIPBOARD_ERROR);
                let text = self
                    .clipboard
                    .read()
                    .ok()
                    .and_then(|data| data.text)
                    .filter(|text| text.len() <= COPY_BYTES)
                    .ok_or_else(bad)?;
                let bytes = STANDARD
                    .decode(text.strip_prefix(SHEET_PREFIX).ok_or_else(bad)?)
                    .map_err(|_| bad())?;
                if !bytes.starts_with(b"PK") {
                    return Err(bad());
                }
                let other = EditSession::open(
                    &bytes,
                    Some("sheet.xlsx"),
                    &jadawel_core::SecurityLimits::desktop(),
                )
                .map_err(|_| bad())?;
                other.ensure_editable()?;
                if other.workbook().sheets.len() != 1 {
                    return Err(bad());
                }
                let copy = self.session.import_sheet(other.workbook(), 0)?;
                self.open_sheet(copy);
            }
            "group" => {
                if self.group.contains(&sheet) {
                    self.group.retain(|&i| i != sheet);
                } else {
                    self.group.push(sheet);
                }
            }
            "ungroup" => self.group.clear(),
            "duplicate" => {
                let copy = self.session.duplicate_sheet(sheet)?;
                let missing = self.session.missing_on_copy(copy);
                self.notice = crate::loss_text::for_sheet_copy(&missing, w.get_ui_rtl());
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
        if matches!(kind, "duplicate" | "up" | "down" | "hide" | "paste-sheet") {
            self.group.clear();
        }
        tracing::debug!(sheet, grouped = self.group.len(), "completed sheet command");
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
        self.group.clear();
        tracing::debug!(from, to, "moved sheet");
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
    pub(super) fn open_sheet(&mut self, sheet: usize) {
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
        let sheets = self.session.workbook().sheets.iter();
        let words: Vec<i32> = sheets
            .filter(|sheet| sheet.is_visible())
            .map(|sheet| sheet.tab_color.map_or(-1, words))
            .collect();
        let tools = w.global::<SheetTools>();
        let marks: Vec<bool> = self
            .shown_sheets()
            .into_iter()
            .map(|i| self.group.contains(&i))
            .collect();
        if !tools.get_marked().iter().eq(marks.iter().copied()) {
            tools.set_marked(ModelRc::from(Rc::new(VecModel::from(marks))));
        }
        let count = self.group.len();
        let status = match (count, self.group.contains(&self.sheet), w.get_ui_rtl()) {
            (0, _, _) => String::new(),
            (2.., true, true) => format!("الكتابة في {count} أوراق"),
            (2.., true, false) => format!("Typing on {count} sheets"),
            (_, _, true) => format!("أوراق محددة: {count} · الكتابة هنا فقط"),
            (_, _, false) => format!("{count} selected · Typing here only"),
        };
        tools.set_group_status(status.into());
        let old = tools.get_color_words();
        if !old.iter().eq(words.iter().copied()) {
            tools.set_color_words(ModelRc::from(Rc::new(VecModel::from(words))));
        }
        let own = self.current().tab_color;
        tools.set_has_color(own.is_some());
        tools.set_tab_color(own.map(shown).unwrap_or_default());
        let old = tools.get_colors();
        if !old.iter().eq(colors.iter().copied()) {
            tools.set_colors(ModelRc::from(Rc::new(VecModel::from(colors))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_has_the_words_that_fit_it() {
        for (code, name, tone) in [
            ("#000000", 0, 0),
            ("#ffffff", 1, 0),
            ("#808080", 2, 0),
            ("#c81e1e", 3, 0),
            ("#ffc000", 6, 0),
            ("#7a4a1e", 5, 0),
            ("#047857", 7, 2),
            ("#2686eb", 9, 0),
            ("#e7f0fd", 1, 0),
            ("#bdd7ee", 9, 1),
            ("#db2777", 11, 0),
        ] {
            let color = parse_colour(code).unwrap();
            assert_eq!(words(color), 3 * name + tone, "{code}");
        }
    }
}
