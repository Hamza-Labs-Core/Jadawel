// SPDX-License-Identifier: MPL-2.0
//! What the format pane and its dialogs do to the selection, and what they show of it.
use super::*;
use crate::{CellFormat, FormatSample, TypedColour};
use jadawel_core::edit::{font_size, number_format_is_valid, NUMBER_FORMAT_MESSAGE};
use jadawel_core::model::{BorderEdge, BorderLineStyle, VerticalAlign, MAX_INDENT};
use jadawel_core::numfmt::is_date_time_format;
use jadawel_core::{BorderPatch, Workbook};

pub(super) const SIZE_MESSAGE: &str = "Type a font size between 1 and 409.";
pub(super) const FONT_MESSAGE: &str = "Type a font name of 1 to 31 characters.";
pub(super) const COLOUR_MESSAGE: &str = "Type a color such as #1D4ED8.";

/// The codes that the dialog offers, besides those in the pane.
const CODES: [&str; 12] = [
    "0",
    "0.00",
    "#,##0",
    "#,##0.00;[Red]-#,##0.00",
    "0.0%",
    "# ?/?",
    "dd/mm/yyyy",
    "dddd d mmmm yyyy",
    "[$-1170000]dd/mm/yyyy",
    "[h]:mm",
    "#,##0.0,\"K\"",
    "#,##0.00 \"ر.س\"",
];
/// The lines, in the order of the buttons.
const LINES: [BorderLineStyle; 7] = [
    BorderLineStyle::Thin,
    BorderLineStyle::Medium,
    BorderLineStyle::Thick,
    BorderLineStyle::Hair,
    BorderLineStyle::Dotted,
    BorderLineStyle::Dashed,
    BorderLineStyle::Double,
];
const VERTICAL: [VerticalAlign; 5] = [
    VerticalAlign::Top,
    VerticalAlign::Center,
    VerticalAlign::Bottom,
    VerticalAlign::Justify,
    VerticalAlign::Distributed,
];

/// Announce the imported effects that the format buttons cannot describe.
fn style_note(style: &CellStyle, ar: bool) -> String {
    use jadawel_core::model::{HorizontalAlign, ScriptPosition, Underline};
    let a = style.alignment;
    let e = &style.font.effects;
    let b = style.borders;
    let mut words = Vec::new();
    if let Some(name) = style.named.as_deref().filter(|name| *name != "Normal") {
        let label = jadawel_core::styles::GALLERY
            .iter()
            .find(|g| g.0 == name)
            .map_or(name, |g| if ar { g.1 } else { g.0 });
        words.push(label);
    }
    for (show, en, arabic) in [
        (
            style.fill.has_other_fill
                && style
                    .fill
                    .imported
                    .as_ref()
                    .is_some_and(|f| f.pattern.is_some()),
            "Pattern fill",
            "تعبئة بنقش",
        ),
        (
            style
                .fill
                .imported
                .as_ref()
                .is_some_and(|f| !f.stops.is_empty()),
            "Gradient fill",
            "تعبئة متدرجة",
        ),
        (
            b.diagonal_up && b.diagonal.style != BorderLineStyle::None,
            "Upward diagonal border",
            "حد قطري صاعد",
        ),
        (
            b.diagonal_down && b.diagonal.style != BorderLineStyle::None,
            "Downward diagonal border",
            "حد قطري هابط",
        ),
        (
            style.font.underline && e.underline == Underline::Double,
            "Double underline",
            "تسطير مزدوج",
        ),
        (
            style.font.underline && e.underline == Underline::SingleAccounting,
            "Accounting underline",
            "تسطير محاسبي",
        ),
        (
            style.font.underline && e.underline == Underline::DoubleAccounting,
            "Double accounting underline",
            "تسطير محاسبي مزدوج",
        ),
        (
            e.position == ScriptPosition::Superscript,
            "Superscript",
            "نص مرتفع",
        ),
        (
            e.position == ScriptPosition::Subscript,
            "Subscript",
            "نص منخفض",
        ),
        (a.shrink_to_fit, "Shrink to fit", "تصغير للاحتواء"),
        (
            a.horizontal == HorizontalAlign::CenterContinuous,
            "Center across selection",
            "توسيط عبر التحديد",
        ),
        (
            a.horizontal == HorizontalAlign::Distributed,
            "Distributed horizontally",
            "توزيع أفقي",
        ),
        (
            a.vertical == VerticalAlign::Distributed,
            "Distributed vertically",
            "توزيع رأسي",
        ),
        (
            a.vertical == VerticalAlign::Justify,
            "Justified vertically",
            "ضبط رأسي",
        ),
        (
            a.text_rotation == 255,
            "Stacked text separates Arabic letters. Rotate 90° to keep them joined.",
            "التكديس يفصل الحروف العربية. دوّر النص 90° للحفاظ على اتصالها.",
        ),
        (
            a.reading_order == 2,
            "Right to left",
            "من اليمين إلى اليسار",
        ),
        (
            a.reading_order == 1,
            "Left to right",
            "من اليسار إلى اليمين",
        ),
    ] {
        if show {
            words.push(if ar { arabic } else { en });
        }
    }
    let mut note = words.join(if ar { "، " } else { ", " });
    if !matches!(a.text_rotation, 0 | 255) {
        note.push_str(&format!(" {}°", a.text_rotation));
    }
    note
}

fn hex(color: slint::Color) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        color.red(),
        color.green(),
        color.blue()
    )
}

/// `#1D4ED8`, `1d4ed8` or `#14d`.
pub(super) fn parse_colour(text: &str) -> Option<Color> {
    let digits = text.trim();
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => Color::from_hex(digits),
        3 => Color::from_hex(&digits.chars().flat_map(|c| [c, c]).collect::<String>()),
        _ => None,
    }
}

pub(super) fn shown(color: Color) -> slint::Color {
    slint::Color::from_rgb_u8(color.r, color.g, color.b)
}

/// A number typed with the digits of either language.
pub(super) fn number(text: &str) -> Option<f32> {
    let latin: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            '٫' | ',' => '.',
            c => c,
        })
        .collect();
    latin.parse().ok()
}

fn sample(book: &Workbook, value: &CellValue, code: &str) -> String {
    let example = CellValue::Number(if is_date_time_format(code) {
        46_071.562_5
    } else {
        1_234.5
    });
    let value = match value {
        CellValue::Number(_) => value,
        CellValue::Text(_) | CellValue::RichText(_) if code == "@" => value,
        _ => &example,
    };
    let mut text = book.format_with_code(value, code).text;
    if let Some((end, _)) = text.char_indices().nth(120) {
        text.truncate(end);
    }
    text
}

pub(super) fn bind(win: &Window, editor: &Rc<RefCell<Editor>>) {
    let format = win.global::<CellFormat>();
    format.set_codes(ModelRc::from(Rc::new(VecModel::from(
        CODES.map(SharedString::from).to_vec(),
    ))));
    let weak = win.as_weak();
    let model = editor.clone();
    format.on_apply(move |kind, value| {
        let Some(w) = weak.upgrade() else {
            return false;
        };
        if !can_change(&w) {
            return false;
        }
        let mut e = model.borrow_mut();
        let result = e.format_cells(&w, &kind, &value);
        e.finish(&w, result)
    });
    format.on_reads_right(|text| !text.starts_with('=') && jadawel_core::text::is_rtl_text(&text));
    format.on_hex(|color| hex(color).into());
    let weak = win.as_weak();
    format.on_is_away(move || {
        let win = weak.upgrade();
        win.is_some_and(|w| crate::composing::is_away(w.window()))
    });
    format.on_typed(|text| {
        let color = parse_colour(&text);
        TypedColour {
            valid: color.is_some(),
            colour: color.map(shown).unwrap_or_default(),
        }
    });
    let model = Rc::downgrade(editor);
    format.on_sample(move |code, _| {
        let valid = number_format_is_valid(&code);
        let text = model
            .upgrade()
            .filter(|_| valid)
            .and_then(|e| {
                let e = e.try_borrow().ok()?;
                Some(sample(e.session.workbook(), &e.value(), &code))
            })
            .unwrap_or_default();
        FormatSample {
            valid,
            text: text.into(),
        }
    });
}

impl Editor {
    fn value(&self) -> CellValue {
        let (row, col) = self.active();
        self.current()
            .get_cell(row, col)
            .map_or(CellValue::Empty, |cell| cell.value.clone())
    }

    pub(super) fn format_code(&self) -> &str {
        let style = self.style();
        style
            .num_fmt_code
            .as_deref()
            .or_else(|| {
                let formats = &self.session.workbook().number_formats;
                formats.get(&style.num_fmt_id).map(AsRef::as_ref)
            })
            .or_else(|| jadawel_core::numfmt::builtin_format_code(style.num_fmt_id))
            .unwrap_or("General")
    }

    pub(super) fn sync_format(&self, w: &Window) {
        let format = w.global::<CellFormat>();
        let style = self.style();
        format.set_style_note(style_note(style, w.get_ui_rtl()).into());
        format.set_underline(style.font.underline);
        format.set_strikethrough(style.font.strikethrough);
        format.set_size(style.font.size_pt.to_string().into());
        let vertical = VERTICAL.iter().position(|v| *v == style.alignment.vertical);
        format.set_vertical(vertical.map_or(-1, |i| i as i32));
        format.set_order(style.alignment.reading_order.into());
        format.set_angle(style.alignment.text_rotation.into());
        format.set_shrink(style.alignment.shrink_to_fit);
        format.set_horizontal(
            if style.alignment.horizontal == HorizontalAlign::CenterContinuous {
                4
            } else {
                w.get_alignment()
            },
        );
        format.set_indent(style.alignment.indent.into());
        format.set_wrap(style.alignment.wrap_text);
        format.set_has_fill(style.fill.background.is_some() || style.fill.has_other_fill);
        format.set_has_ink(style.font.color.is_some());
        format.set_fill(style.fill.background.map(shown).unwrap_or_default());
        format.set_ink(style.font.color.map(shown).unwrap_or_default());
        format.set_code(self.format_code().into());
        let (value, book) = (self.value(), self.session.workbook());
        let mut en = Vec::new();
        let mut ar = Vec::new();
        let mut names = Vec::new();
        for (name, arabic, _) in jadawel_core::styles::GALLERY {
            en.push(SharedString::from(name));
            ar.push(SharedString::from(arabic));
            names.push(SharedString::from(name));
        }
        for n in &book.named_styles {
            if !jadawel_core::styles::GALLERY
                .iter()
                .any(|g| g.0 == &*n.name)
            {
                let name = SharedString::from(&*n.name);
                en.push(name.clone());
                ar.push(name.clone());
                names.push(name);
            }
        }
        format.set_gallery(ModelRc::from(Rc::new(VecModel::from(en))));
        format.set_gallery_ar(ModelRc::from(Rc::new(VecModel::from(ar))));
        format.set_style_names(ModelRc::from(Rc::new(VecModel::from(names))));
        format.set_theme_pair(book.theme_pair as i32);
        format.set_palette(match book.theme_colors.get(4).map(|c| (c.r, c.g, c.b)) {
            Some((0, 109, 119)) => 1,
            Some((128, 61, 88)) => 2,
            _ => 0,
        });
        let samples = FORMATS.map(|code| sample(book, &value, code).into());
        format.set_samples(ModelRc::from(Rc::new(VecModel::from(samples.to_vec()))));
        format.set_revision(format.get_revision().wrapping_add(1));
    }

    fn apply_dialog(&mut self, w: &Window, code: &str) -> Result<()> {
        let f = w.global::<CellFormat>();
        let style = self.style();
        let mut patch = StylePatch::default();
        let bad = || {
            invalid(if w.get_ui_rtl() {
                "أدخل زاوية بين -90 و90 ومسافة بادئة بين 0 و250."
            } else {
                "Enter an angle from -90 to 90 and an indent from 0 to 250."
            })
        };
        if code != self.format_code() {
            if !number_format_is_valid(code) {
                return Err(invalid(NUMBER_FORMAT_MESSAGE));
            }
            patch.num_fmt_id = Some(0);
            patch.num_fmt_code = Some((code != "General").then(|| Arc::from(code)));
        }
        if !f.get_new_indent().is_empty() {
            let n = number(&f.get_new_indent())
                .filter(|n| n.fract() == 0. && (0.0..=f32::from(MAX_INDENT)).contains(n))
                .ok_or_else(bad)?;
            patch.indent = Some(n as u8);
        }
        if !f.get_new_angle().is_empty() {
            let n = number(&f.get_new_angle())
                .filter(|n| n.fract() == 0. && (-90.0..=90.).contains(n))
                .ok_or_else(bad)?;
            patch.text_rotation = Some(n as i16);
        }
        if f.get_stacked() {
            patch.text_rotation = Some(255);
        }
        patch.horizontal_align = if f.get_new_horizontal() == 4 {
            Some(HorizontalAlign::CenterContinuous)
        } else {
            ALIGN.get(f.get_new_horizontal() as usize).copied()
        };
        patch.vertical_align = VERTICAL.get(f.get_new_vertical() as usize).copied();
        patch.reading_order = (0..=2)
            .contains(&f.get_new_order())
            .then_some(f.get_new_order() as u8);
        patch.wrap_text = f.get_toggle_wrap().then_some(!style.alignment.wrap_text);
        patch.shrink_to_fit = f
            .get_toggle_shrink()
            .then_some(!style.alignment.shrink_to_fit);
        patch.bold = f.get_toggle_bold().then_some(!style.font.bold);
        patch.italic = f.get_toggle_italic().then_some(!style.font.italic);
        let name = f.get_new_font();
        if !name.is_empty() {
            let name = name.trim();
            if !(1..=31).contains(&name.encode_utf16().count())
                || name.chars().any(char::is_control)
            {
                return Err(invalid(FONT_MESSAGE));
            }
            patch.font_family = Some(Arc::from(name));
        }
        if !f.get_new_size().is_empty() {
            patch.font_size_pt = Some(
                number(&f.get_new_size())
                    .and_then(font_size)
                    .ok_or_else(|| invalid(SIZE_MESSAGE))?,
            );
        }
        for (color, target) in [
            (f.get_new_fill(), &mut patch.fill_color),
            (f.get_new_ink(), &mut patch.text_color),
        ] {
            if !color.is_empty() {
                *target = Some(if color == "-" {
                    None
                } else {
                    Some(parse_colour(&color).ok_or_else(|| invalid(COLOUR_MESSAGE))?)
                });
            }
        }
        let edge = BorderEdge {
            style: LINES
                .get(f.get_line() as usize)
                .copied()
                .unwrap_or(BorderLineStyle::Thin),
            color: parse_colour(&hex(f.get_line_colour())),
        };
        let border = match f.get_border_mode() {
            1 => Some(BorderPatch::all(edge)),
            2 => Some(BorderPatch::outside(edge)),
            3 => Some(BorderPatch::none()),
            _ => None,
        };
        let mode = f.get_merge_mode();
        if mode == 2 {
            patch.horizontal_align = Some(HorizontalAlign::Center);
        }
        let sheet = self.sheet;
        let areas = self.picked_areas();
        self.session.as_one_step(|session| {
            for area in areas {
                let (r1, c1, r2, c2) = corners(area);
                match mode {
                    1 | 2 => session.merge_cells(sheet, r1, c1, r2, c2)?,
                    3 => session.merge_across(sheet, area)?,
                    4 => session.unmerge_cells(sheet, r1, c1, r2, c2)?,
                    _ => {}
                }
                if patch != StylePatch::default() {
                    session.set_range_style(sheet, r1, c1, r2, c2, &patch)?;
                }
                if let Some(borders) = &border {
                    session.set_range_borders(sheet, area, borders)?;
                }
            }
            Ok(())
        })?;
        self.lay_out();
        self.reveal();
        Ok(())
    }

    fn format_cells(&mut self, w: &Window, kind: &str, value: &str) -> Result<()> {
        let index = || value.parse::<i32>().unwrap_or(-1);
        match kind {
            "bold" => return self.execute(w, Action::Bold, 0),
            "italic" => return self.execute(w, Action::Italic, 0),
            "align" => return self.execute(w, Action::Align, index()),
            "format" => return self.execute(w, Action::Format, index()),
            "fill-swatch" => return self.execute(w, Action::Fill, index()),
            "ink-swatch" => return self.execute(w, Action::Ink, index()),
            _ => {}
        }
        if kind == "chart" {
            self.commit_here(w)?;
            return self.color_chart(w, value);
        }
        if let Some(at) = kind.strip_prefix("map-").and_then(|at| at.parse().ok()) {
            self.commit_here(w)?;
            return self.color_map(w, at, value);
        }
        if let Some(part) = kind.strip_prefix("rule-") {
            let colour = parse_colour(value).ok_or_else(|| invalid(COLOUR_MESSAGE))?;
            self.color_rule(part, colour);
            return Ok(());
        }
        self.commit_here(w)?;
        if self.viewport.selection.is_none() {
            return Err(invalid("No visible cells"));
        }
        let colour = || parse_colour(value).ok_or_else(|| invalid(COLOUR_MESSAGE));
        let format = w.global::<CellFormat>();
        let (sheet, areas) = (self.sheet, self.picked_areas());
        if kind == "cells" {
            return self.apply_dialog(w, value);
        }
        let mut patch = StylePatch::default();
        match kind {
            "named" => patch = self.session.style_patch(value)?,
            "create-style" | "modify-style" => {
                let st = self.style().clone();
                return self
                    .session
                    .capture_style(value, st, kind == "modify-style");
            }
            "delete-style" => return self.session.delete_style(value),
            "workbook-theme" => {
                let choice = index() as usize;
                return self.session.set_theme(choice / 3, choice % 3);
            }
            "line" => {
                format.set_line_colour(shown(colour()?));
                return Ok(());
            }
            "borders" => {
                let edge = BorderEdge {
                    style: LINES
                        .get(format.get_line() as usize)
                        .copied()
                        .unwrap_or(BorderLineStyle::Thin),
                    color: parse_colour(&hex(format.get_line_colour())),
                };
                let one = Some(edge);
                let borders = match value {
                    "none" => BorderPatch::none(),
                    "all" => BorderPatch::all(edge),
                    "outside" => BorderPatch::outside(edge),
                    "inside" => BorderPatch::inside(edge),
                    side => {
                        let mut borders = BorderPatch::default();
                        match side {
                            "left" => borders.left = one,
                            "right" => borders.right = one,
                            "top" => borders.top = one,
                            _ => borders.bottom = one,
                        }
                        borders
                    }
                };
                return self.session.for_each(&areas, |session, area| {
                    session.set_range_borders(sheet, area, &borders)
                });
            }
            "wrap" => patch.wrap_text = Some(!self.style().alignment.wrap_text),
            "underline" => patch.underline = Some(!self.style().font.underline),
            "strikethrough" => patch.strikethrough = Some(!self.style().font.strikethrough),
            "size" => {
                let size = number(value).and_then(font_size);
                patch.font_size_pt = Some(size.ok_or_else(|| invalid(SIZE_MESSAGE))?);
            }
            "font" => {
                // Excel takes names of up to 31 characters.
                let name = value.trim();
                let fits = (1..=31).contains(&name.encode_utf16().count());
                if !fits || name.chars().any(char::is_control) {
                    return Err(invalid(FONT_MESSAGE));
                }
                patch.font_family = Some(Arc::from(name));
            }
            "vertical" => {
                let vertical = VERTICAL.get(index() as usize).copied();
                patch.vertical_align = Some(vertical.ok_or_else(|| invalid("Invalid alignment"))?);
            }
            "indent" => {
                let indent = index().clamp(0, MAX_INDENT.into()) as u8;
                patch.indent = Some(indent);
            }
            "fill" => patch.fill_color = Some(Some(colour()?)),
            "ink" => patch.text_color = Some(Some(colour()?)),
            "number-format" => {
                if !number_format_is_valid(value) {
                    return Err(invalid(NUMBER_FORMAT_MESSAGE));
                }
                patch.num_fmt_id = Some(0);
                patch.num_fmt_code = Some((value != "General").then(|| Arc::from(value)));
            }
            _ => return Err(invalid("Invalid alignment")),
        }
        self.session.for_each(&areas, |session, area| {
            let (r1, c1, r2, c2) = corners(area);
            session.set_range_style(sheet, r1, c1, r2, c2, &patch)
        })?;
        if matches!(
            kind,
            "named" | "size" | "font" | "wrap" | "indent" | "number-format"
        ) {
            // Rows grow with their text.
            self.lay_out();
            self.reveal();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_style_is_described_in_both_languages() {
        let mut style = CellStyle::default();
        assert!(style_note(&style, false).is_empty());
        style.font.underline = true;
        style.font.effects.underline = jadawel_core::model::Underline::DoubleAccounting;
        style.alignment.reading_order = 2;
        style.alignment.shrink_to_fit = true;
        let en = style_note(&style, false);
        let ar = style_note(&style, true);
        assert!(
            en.contains("Double accounting underline")
                && en.contains("Right to left")
                && en.contains("Shrink to fit")
        );
        assert!(
            ar.contains("تسطير محاسبي مزدوج")
                && ar.contains("من اليمين إلى اليسار")
                && ar.contains("تصغير للاحتواء")
        );
    }

    #[test]
    fn colours_and_sizes_are_read_as_people_type_them() {
        let blue = Some(Color::rgb(0x1d, 0x4e, 0xd8));
        for text in ["#1D4ED8", "1d4ed8", "  #1d4ED8 "] {
            assert_eq!(parse_colour(text), blue, "{text}");
        }
        assert_eq!(parse_colour("#14d"), Some(Color::rgb(0x11, 0x44, 0xdd)));
        for text in ["", "#", "#12345", "blue", "#1d4ed8ff", "٠٠٠٠٠٠"] {
            assert_eq!(parse_colour(text), None, "{text}");
        }
        assert_eq!(number("10.5"), Some(10.5));
        assert_eq!(number(" ١٠٫٥ "), Some(10.5));
        assert_eq!(number("ten"), None);
    }

    #[test]
    fn every_offered_format_is_one_that_excel_opens() {
        let book = Workbook::new("a", jadawel_core::SourceFormat::Xlsx);
        for code in FORMATS.into_iter().chain(CODES) {
            assert!(number_format_is_valid(code), "{code}");
            let text = sample(&book, &CellValue::Empty, code);
            assert!(!text.is_empty() && !text.contains('#'), "{code}: {text}");
        }
        assert_eq!(
            sample(&book, &CellValue::Number(46_071.0), FORMATS[5]),
            "1447-09-01"
        );
        assert_eq!(sample(&book, &CellValue::text("007"), "@"), "007");
    }
}
